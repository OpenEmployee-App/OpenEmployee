import { labelRoster } from "./employee-labels.js";

function time(seconds) {
  if (seconds === 0) return "0 sec";
  const hours = Math.floor(seconds / 3600), minutes = Math.floor(seconds / 60) % 60;
  return [hours && hours + " hr", minutes && minutes + " min", seconds % 60 && seconds % 60 + " sec"].filter(Boolean).join(" ");
}

export function previewPanel({api, node, button, seat, current}) {
  const panel = node("details", "", "private-previews");
  const title = node("summary", "Private previews");
  title.setAttribute("aria-label", "Private previews for " + (seat.label || seat.name));
  panel.append(title);
  const root = "/workspaces/" + seat.id;
  let version = 0, pending, timer;
  const visible = token => current() && panel.open && token === version;
  const secondary = (text, click) => button(text, click, "secondary");
  const feedback = (text, failed = false) => {
    const box = node("p", text, failed ? "preview-alert" : "preview-note");
    box.setAttribute("role", failed ? "alert" : "status");
    return box;
  };

  panel.ontoggle = () => {
    ++version;
    clearTimeout(timer);
    panel.replaceChildren(title);
    if (panel.open) load();
  };

  function unavailable(text) {
    ++version;
    const refresh = secondary("Refresh previews", () => load());
    panel.replaceChildren(title, feedback(text, true), refresh);
    refresh.focus();
  }

  async function load(after, reopen, note) {
    const token = ++version;
    clearTimeout(timer);
    panel.replaceChildren(title, feedback("Checking previews..."));
    if (pending) await pending;
    if (!visible(token)) return;
    try {
      const page = await api(root + "/previews" + (after ? "?after=" + encodeURIComponent(after) : ""));
      if (!visible(token)) return;
      const header = node("div", "", "preview-toolbar");
      const refresh = secondary("Refresh previews", () => load(after));
      if (!page.items.length && !after) {
        header.append(node("span", page.hosts.length ? "No previews registered." : "No compatible computer host is configured."));
      } else header.append(refresh);
      if (page.hosts.length) header.append(button("Register service", () => setup(page.hosts)));
      panel.replaceChildren(title, header);
      if (note) panel.append(feedback(note));
      for (const service of page.items) panel.append(row(service, after, reopen));
      if (after || page.next_after) {
        const nav = node("div", "", "preview-actions");
        if (after) nav.append(secondary("First page", () => load()));
        if (page.next_after) nav.append(secondary("Next page", () => load(page.next_after)));
        panel.append(nav);
      }
      if (note || after || reopen) (panel.querySelector("details[open] summary") || title).focus();
    } catch {
      if (visible(token)) unavailable((note ? note + " " : "") + "Could not load previews. Check administrator access.");
    }
  }

  async function write(path, options, note, after, reopen) {
    if (!current() || !panel.open || pending) return;
    const token = ++version;
    clearTimeout(timer);
    panel.replaceChildren(title, feedback("Saving..."));
    pending = api(path, options).then(() => null, error => error);
    const error = await pending;
    pending = null;
    if (!visible(token)) return;
    if (!error) return load(after, reopen, note);
    if (error.status === 409) return unavailable("Host or hostname unavailable. Refresh and check the registration.");
    if (error.status === 422) return unavailable("Registration refused. Check the addresses, viewers and limits.");
    if ([401,403,404].includes(error.status)) return unavailable("Access changed. Refresh to check the current permissions.");
    unavailable("Change not confirmed. Refresh previews before trying again.");
  }

  function row(service, after, reopen) {
    const card = node("section", "", "preview-row");
    const head = node("div", "", "preview-heading");
    const identity = node("div");
    identity.append(node("strong", service.label), node("small", service.hostname));
    const limit = node("div", "", "preview-allowance");
    const left = service.remaining_seconds;
    const allowance = service.daily_viewer_seconds;
    limit.append(node("strong", allowance == null ? "No daily cap" : left === 0 ? "No time left today" : time(left) + " left today"));
    if (allowance != null) {
      limit.append(node("small", time(allowance) + " per day, UTC"));
      if (service.tomorrow_reserved_seconds) limit.append(node("small", time(service.tomorrow_reserved_seconds) + " reserved tomorrow"));
    }
    identity.append(node("small", time(service.max_seconds) + " per visit"));
    head.append(identity, limit);
    const people = labelRoster(service.viewers);
    const group = node("details", "", "preview-viewers");
    group.open = service.id === reopen;
    group.append(node("summary", people.length + (people.length === 1 ? " viewer" : " viewers")));
    if (!people.length) group.append(feedback("No one can open this service."));
    for (const person of people) {
      const line = node("div", "", "preview-person");
      const name = person.label || (person.shared_name ? person.id.slice(-6) + " \u00b7 " + person.name : person.name);
      const identity = node("div");
      identity.append(node("strong", name));
      if (!person.enabled || person.reserved) identity.append(node("small", person.enabled ? "Visit reserved" : "Account disabled"));
      const remove = secondary("Remove", () => {
        const cancel = secondary("Cancel", () => {
          line.replaceChildren(identity, remove);
          remove.focus();
        });
        const confirm = button("Remove viewer", () => {
          if (!line.isConnected || !group.open) return;
          write("/preview-services/" + service.id + "/viewers/" + person.id, {method:"DELETE"},
            "Removed " + name + " from " + service.label + ".", after, service.id);
        }, "retire-confirm");
        const actions = node("div", "", "preview-actions");
        actions.append(cancel, confirm);
        line.replaceChildren(node("p", "Remove " + name + "? This ends their current visit and unused links."), actions);
        cancel.focus();
      });
      remove.setAttribute("aria-label", "Remove " + name + " from " + service.label);
      line.append(identity, remove);
      group.append(line);
    }
    card.append(head, group);
    return card;
  }

  function setup(hosts) {
    const token = ++version;
    const form = node("form", "", "preview-setup");
    const grid = node("div", "", "preview-fields");
    const field = (description, type, hint) => {
      const label = node("label", description);
      const input = node(type === "select" ? "select" : "input");
      if (type !== "select") input.type = type;
      input.required = true;
      input.autocomplete = "off";
      if (hint) input.placeholder = hint;
      label.append(input);
      grid.append(label);
      return input;
    };
    const name = field("Service name", "text", "Monthly report");
    name.maxLength = 160;
    let host;
    if (hosts.length === 1) {
      const fixed = node("div", hosts[0].simulated ? "Computer host (simulated)" : "Computer host", "preview-host");
      fixed.append(node("span", hosts[0].name));
      grid.append(fixed);
    } else {
      host = field("Computer host", "select");
      for (const item of hosts) host.add(new Option(item.name + (item.simulated ? " (simulated)" : ""), item.name));
    }
    const endpoint = field("Private service URL", "url", "https://app.local/file");
    const origin = field("Preview origin", "url", "https://report.test");
    const seconds = field("Visit limit (seconds)", "number");
    Object.assign(seconds, {min:"30",max:"3600",value:"300"});
    const daily = field("Daily limit (seconds)", "number", "No daily cap");
    Object.assign(daily, {min:"0",max:"22118400",required:false});
    const help = node("small", "All viewers share the daily limit. It resets at midnight UTC. Zero blocks new visits.");
    const selected = new Map();
    const picker = node("fieldset");
    const search = node("input");
    search.type = "search";
    search.maxLength = 60;
    search.placeholder = "Find someone by name";
    search.setAttribute("aria-label", "Find viewers");
    const choices = node("div", "", "preview-choices");
    const chosen = node("div", "", "preview-selected");
    const result = feedback("");
    const submit = node("button", "Register preview");
    submit.type = "submit";
    submit.disabled = true;
    const actions = node("div", "", "preview-actions");
    actions.append(secondary("Cancel", () => { load(); title.focus(); }), submit);
    let revision = 0;
    function renderSelected() {
      chosen.replaceChildren();
      for (const person of selected.values()) {
        const label = person.label || person.name;
        const unselect = secondary(label, () => {
          selected.delete(person.id);
          renderSelected();
          find();
          search.focus();
        });
        unselect.setAttribute("aria-label", "Deselect " + label);
        chosen.append(unselect);
      }
      submit.disabled = !selected.size;
    }
    function find() {
      clearTimeout(timer);
      const id = ++revision, q = search.value.trim();
      choices.replaceChildren();
      result.textContent = "";
      if (!q) return;
      result.textContent = "Searching...";
      timer = setTimeout(async () => {
        const fresh = () => visible(token) && revision === id;
        try {
          const page = await api(root + "/preview-viewers?q=" + encodeURIComponent(q));
          if (!fresh()) return;
          result.textContent = page.more ? "First 12 matches. Refine your search." : !page.items.length ? "No matching accounts." : "";
          for (const person of labelRoster(page.items)) {
            const label = person.label || person.name;
            const add = secondary(label, () => {
              if (!fresh() || selected.size >= 256) return;
              selected.set(person.id, person);
              renderSelected();
              search.value = "";
              find();
              search.focus();
            });
            add.setAttribute("aria-label", "Add " + label);
            add.disabled = selected.has(person.id) || selected.size >= 256;
            choices.append(add);
          }
        } catch (err) {
          if (!fresh()) return;
          if ([401,403,404].includes(err.status)) unavailable("Access changed. Refresh previews to check access.");
          else result.textContent = "Search unavailable. Try again.";
        }
      }, 180);
    }
    search.oninput = find;
    search.onkeydown = e => { if (e.key === "Enter") { e.preventDefault(); choices.querySelector("button:not(:disabled)")?.focus(); } };
    picker.append(node("legend", "Who can view"), chosen, search, result, choices);
    const error = feedback("", true);
    form.append(grid, help, picker, error, actions);
    panel.replaceChildren(title, form);
    name.focus();
    form.onsubmit = event => {
      event.preventDefault();
      if (!visible(token) || !selected.size) return;
      let target, site;
      try {
        target = new URL(endpoint.value);
        site = new URL(origin.value);
        const local = ["localhost","127.0.0.1","[::1]"].includes(target.hostname);
        if (site.protocol !== "https:" || site.pathname !== "/" ||
          site.hostname === location.hostname || site.hostname === target.hostname ||
          (target.protocol !== "https:" && !(target.protocol === "http:" && local)) ||
          [site,target].some(url => url.username || url.password || url.search || url.hash)) throw Error();
      } catch {
        error.textContent = "Use a private service URL and a separate HTTPS preview hostname, without credentials or query strings.";
        origin.focus();
        return;
      }
      if (!name.value.trim()) { error.textContent = "Enter a service name."; name.focus(); return; }
      const registration = {seat:seat.id, host:host?.value || hosts[0].name, label:name.value.trim(),
        endpoint:target.href,preview_origin:site.origin,console_origin:location.origin,
        max_seconds:seconds.valueAsNumber,daily_viewer_seconds:daily.value ? daily.valueAsNumber : null,
        viewers:[...selected.keys()]};
      write("/preview-services", {method:"POST",body:JSON.stringify(registration)}, "Registered " + registration.label + ".");
    };
  }
  return panel;
}
