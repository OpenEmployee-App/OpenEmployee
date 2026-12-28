function luminance(color) {
  return [0.2126, 0.7152, 0.0722].reduce((sum, weight, index) => {
    const value = parseInt(color.slice(index * 2 + 1, index * 2 + 3), 16) / 255;
    return sum + weight * (value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4);
  }, 0);
}

function helpProblem(text) {
  if (!text) return "";
  try {
    const url = new URL(text);
    if (/^https:\/\/[^/]/i.test(text) && !/[\s\\]/.test(text) && url.hostname && !url.username && !url.password) return "";
  } catch { /* Incomplete URL. */ }
  return "Enter an HTTPS address without spaces or account details.";
}

async function previewLogo(file) {
  if (file.type !== "image/png" || file.size > 65536) throw new Error("Select a PNG no larger than 64 KiB.");
  const bytes = new Uint8Array(await file.arrayBuffer());
  const header = new DataView(bytes.buffer);
  if (bytes.length < 33 || header.getUint32(0) !== 0x89504e47 || header.getUint32(4) !== 0x0d0a1a0a ||
      header.getUint32(8) !== 13 || header.getUint32(12) !== 0x49484452) throw new Error("Select a valid PNG image.");
  if (header.getUint32(16) > 512 || header.getUint32(20) > 512) throw new Error("Use a logo up to 512 x 512 pixels.");
  for (let offset = 8; offset + 12 <= bytes.length; offset += header.getUint32(offset) + 12) {
    if (header.getUint32(offset + 4) === 0x6163544c) throw new Error("Choose a static PNG without animation.");
  }
  let raw = "";
  for (const byte of bytes) raw += String.fromCharCode(byte);
  const encoded = btoa(raw), preview = new Image();
  preview.src = "data:image/png;base64," + encoded;
  await preview.decode();
  return encoded;
}

export function appearance({ node, request, supervision, current, expired }) {
  const box = node("details", "", "appearance"), notice = node("p", "", "notice");
  const work = node("div");
  box.append(node("summary", "Appearance and white-labeling"), notice, work);
  notice.setAttribute("role", "status");
  supervision.append(box);
  const endpoint = "/enterprise/appearance";
  let generation = 0;

  function error(message) {
    notice.textContent = message;
    notice.classList.add("error");
  }

  function problem(e) {
    if ([401, 402, 403].includes(e.status)) return expired();
    if (e.status === 409) return error("Someone published a newer version. Reopen this section to load it.");
    if (e.status === 422) return error("Check the logo, HTTPS help link and text. Choose a darker primary and a lighter highlight with enough contrast.");
    error("Appearance could not be saved. Reopen this section to confirm the current version.");
  }

  function editor(version, view) {
    const live = () => current() && generation === version && box.open;
    const form = node("form"), revisions = node("code", "Revision " + view.revision);
    const fields = {}, settings = view.appearance || {};
    const identity = node("fieldset"), login = node("fieldset"), delivery = node("fieldset");
    identity.append(node("legend", "Company identity"));
    login.append(node("legend", "Sign-in and work desk"));
    delivery.append(node("legend", "Shared files"));
    const input = (target, key, title, fallback, max, type = "text", required = true) => {
      const long = type === "text" && max > 96;
      const label = node("label", title), field = node(long ? "textarea" : "input");
      if (long) field.rows = 3;
      else field.type = type;
      Object.assign(field, { name:key, required, maxLength:max, value:settings[key] ?? fallback });
      label.append(field);
      fields[key] = field;
      target.append(label);
    };
    input(identity, "name", "Company or product name", "Workplace", 60);
    input(identity, "monogram", "Short mark (1-3 letters)", "W", 3);
    input(identity, "primary", "Dark primary", "#143e34", 7, "color");
    input(identity, "highlight", "Light highlight", "#cfeb9b", 7, "color");
    input(identity, "help_url", "HTTPS help link (optional)", "", 512, "url", false);
    input(login, "desk_heading", "Work desk heading", "Work desk.", 96);
    input(login, "introduction", "Introduction", "Assign work, review decisions and verify outcomes.", 360);
    input(login, "sign_in_label", "Company sign-in link", "Sign in with your company", 80);
    input(login, "notice", "Public notice (optional)", "", 280, "text", false);
    input(delivery, "delivery_heading", "Recipient heading", "Verify to download.", 96);
    input(delivery, "delivery_notice", "Recipient notice (optional)", "", 280, "text", false);
    const file = node("input"), logo = node("label", "Logo (PNG, up to 64 KiB and 512 x 512)");
    file.type = "file";
    file.accept = "image/png";
    logo.append(file);
    const check = (title, checked) => {
      const label = node("label", title, "check"), field = node("input");
      field.type = "checkbox";
      field.checked = checked;
      label.prepend(field);
      identity.append(label);
      return field;
    };
    identity.append(logo);
    const remove = check("Use the short mark instead of a logo", !settings.logo_png);
    const white = check("Remove OpenEmployee attribution from the desk and file pages", settings.white_label ?? true);
    const sample = node("div", "", "sample"), image = node("img"), mark = node("span");
    const name = node("strong"), attribution = node("small", "via OpenEmployee");
    sample.setAttribute("role", "group");
    sample.setAttribute("aria-label", "Company identity preview");
    image.alt = "Selected logo";
    sample.append(image, mark, name, attribution);
    const save = node("button", "Publish appearance"), reset = node("button", "Restore default appearance", "secondary");
    reset.type = "button";
    reset.disabled = !view.appearance;
    const actions = node("div", "", "actions");
    actions.append(save, reset);
    form.append(identity, login, delivery, actions);
    work.replaceChildren(revisions, node("p", "These settings are visible before sign-in. Shared-file recipients also see the company identity and help link."), sample, form);
    let logoData = settings.logo_png ?? null;
    let selection = 0;
    function guidance(control, key) {
      const hint = node("small", "", "appearance-feedback");
      hint.id = "appearance-" + key;
      hint.setAttribute("role", "status");
      control.setAttribute("aria-describedby", hint.id);
      control.parentElement.after(hint);
      return (message, problem = message, invalid = Boolean(problem)) => {
        hint.hidden = !message;
        hint.textContent = message;
        hint.classList.toggle("error", invalid);
        control.setCustomValidity(problem);
        control.setAttribute("aria-invalid", String(Boolean(problem)));
      };
    }
    const help = guidance(fields.help_url, "help");
    const contrast = guidance(fields.highlight, "contrast");
    fields.primary.setAttribute("aria-describedby", "appearance-contrast");
    const imageProblem = guidance(file, "logo");
    const keep = node("button", "Keep current mark", "secondary");
    keep.type = "button";
    keep.hidden = true;
    remove.parentElement.before(keep);
    imageProblem("");
    function discardUpload() {
      selection++;
      file.value = "";
      imageProblem("");
      keep.hidden = true;
      save.disabled = false;
    }
    keep.onclick = () => {
      discardUpload();
      file.focus();
    };
    remove.onchange = () => {
      if (!keep.hidden || save.disabled) discardUpload();
    };
    // Native validation bubbles can cover adjacent controls at phone widths.
    // Keep the inline message and move focus to the first invalid field.
    form.addEventListener("invalid", event => {
      if (!event.target.validity.customError) return;
      event.preventDefault();
      if (form.querySelector("input:invalid, textarea:invalid") === event.target) event.target.focus();
    }, true);
    function draw() {
      help(helpProblem(fields.help_url.value.trim()));
      const dark = luminance(fields.primary.value), light = luminance(fields.highlight.value);
      const ratio = (light + .05) / (dark + .05);
      const primaryIssue = dark > .12 ? "Choose a darker primary color." : "";
      const highlightIssue = !primaryIssue && ratio < 4.5 ? "Choose a lighter highlight for at least 4.5:1 contrast." : "";
      fields.primary.setCustomValidity(primaryIssue);
      fields.primary.setAttribute("aria-invalid", String(Boolean(primaryIssue)));
      contrast(primaryIssue || highlightIssue || "Contrast " + ratio.toFixed(2) + ":1",
        highlightIssue, Boolean(primaryIssue || highlightIssue));
      sample.style.backgroundColor = fields.primary.value;
      sample.style.color = fields.highlight.value;
      name.textContent = fields.name.value;
      attribution.hidden = white.checked;
      mark.textContent = fields.monogram.value;
      remove.disabled = !logoData;
      image.hidden = remove.checked || !logoData;
      mark.hidden = !image.hidden;
      if (!image.hidden) image.src = "data:image/png;base64," + logoData;
    }
    form.oninput = draw;
    draw();
    file.onchange = async () => {
      const chosen = file.files[0];
      if (!chosen) return discardUpload();
      const ticket = ++selection;
      const fresh = () => live() && ticket === selection;
      imageProblem("Checking logo...", "");
      keep.hidden = true;
      save.disabled = true;
      try {
        const data = await previewLogo(chosen);
        if (!fresh()) return;
        logoData = data;
        remove.checked = false;
        imageProblem("");
        draw();
      } catch (e) {
        if (!fresh()) return;
        imageProblem(e instanceof DOMException ? "The logo could not be read. Select a valid PNG image." : e.message);
        keep.hidden = false;
      } finally {
        if (fresh()) save.disabled = false;
      }
    };
    async function publish(next) {
      selection++;
      for (const el of form.elements) el.disabled = true;
      try {
        const result = await request(endpoint, { method:"POST",
          body:JSON.stringify({ expected_revision:view.revision, appearance:next }) });
        if (!live()) return;
        notice.classList.remove("error");
        notice.textContent = "Published. Open a new tab to check sign-in and shared-file pages.";
        editor(version, result);
      } catch (e) {
        if (!live()) return;
        for (const el of form.elements) el.disabled = false;
        reset.disabled = !view.appearance;
        draw();
        problem(e);
      }
    }
    form.onsubmit = event => {
      event.preventDefault();
      if (!live() || save.disabled) return;
      const next = Object.fromEntries(Object.entries(fields).map(([k, field]) =>
        [k, field.value.trim().replace(/\s*\n\s*/g, " ")]));
      next.help_url ||= null;
      next.logo_png = remove.checked ? null : logoData;
      next.white_label = white.checked;
      publish(next);
    };
    reset.onclick = () => {
      if (live() && confirm("Replace this appearance with the default on all pages?")) publish(null);
    };
  }

  box.ontoggle = async () => {
    const version = ++generation;
    work.replaceChildren();
    notice.classList.remove("error");
    if (!box.open) return;
    notice.textContent = "Loading current appearance...";
    try {
      const view = await request(endpoint);
      if (!current() || version !== generation) return;
      notice.textContent = "";
      editor(version, view);
    } catch (e) {
      if (current() && version === generation) problem(e);
    }
  };
}
