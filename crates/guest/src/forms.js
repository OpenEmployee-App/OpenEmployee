function inspectForms(html) {
  const page = document.createElement("template");
  page.innerHTML = html;
  const tree = page.content;
  if (tree.querySelector("base, [form], [formaction], [formmethod], [formtarget], [formenctype]")) return [];
  const forms = tree.querySelectorAll("form");
  if (forms.length > 64) return [];
  const result = [];
  const unmatched = new Map();
  const identifier = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,95}$/;
  const calendar = document.createElement("input");
  calendar.type = "date";
  const count = value => /^(0|[1-9][0-9]{0,6})$/.test(value) && Number(value) <= 1000000;
  const day = value => {
    if (calendar.type !== "date" || !/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
    calendar.value = value;
    return calendar.value === value;
  };
  for (const form of forms) {
    const action = form.getAttribute("action");
    if (!action || !action.startsWith("/") || action.startsWith("//") || action.length > 1024) continue;
    if (form.method === "post") unmatched.set(action,(unmatched.get(action) || 0) + 1);
    if (form.method !== "post" || form.hasAttribute("target") || form.enctype !== "application/x-www-form-urlencoded") continue;
    if (form.closest("[hidden], [inert], [aria-hidden=true], fieldset[disabled]") ||
        form.querySelector("[disabled], [hidden], [inert], [aria-hidden=true], [readonly], [dirname], [multiple]")) continue;
    const buttons = form.querySelectorAll("button"), button = buttons[0];
    if (buttons.length !== 1 || button.type !== "submit" || button.name || form.querySelector("object, output")) continue;
    const inputs = Array.from(form.querySelectorAll("input, textarea, select"));
    const field = inputs[0]?.name, submit_label = button.textContent.trim().replace(/\s+/g, " ");
    if (!field || !identifier.test(field) || !/^[\p{L}\p{N} _-]+$/u.test(submit_label) ||
        new TextEncoder().encode(submit_label).length > 80) continue;
    if (inputs.length === 1 && ["text", "textarea"].includes(inputs[0].type)) {
      // Browsers present an unknown input type as text. It is not a typed match.
      if (inputs[0].localName === "input" && inputs[0].hasAttribute("type") &&
          inputs[0].getAttribute("type").toLowerCase() !== "text") continue;
      result.push({action, field, submit_label});
      continue;
    }
    if (inputs.length === 1 && inputs[0].type === "number") {
      const input = inputs[0];
      if (!count(input.min) || !count(input.max) || Number(input.min) > Number(input.max) ||
          (input.hasAttribute("step") && input.step !== "1") || input.hasAttribute("list") ||
          form.noValidate || button.formNoValidate) continue;
      result.push({action, field, submit_label, count:{min:Number(input.min), max:Number(input.max)}});
      continue;
    }
    if (inputs.length === 1 && inputs[0].type === "date") {
      const input = inputs[0], min = input.min, max = input.max;
      if (!day(min) || !day(max) || min > max || (input.hasAttribute("step") && input.step !== "1") ||
          input.hasAttribute("list") || form.noValidate || button.formNoValidate) continue;
      result.push({action, field, submit_label, date:{min, max}});
      continue;
    }
    // A dropdown and one radio group have the same wire effect. Never infer
    // a value from visible option text or a portal's selected default.
    const single = inputs.length === 1 && inputs[0].type === "select-one";
    if (!single && !inputs.every(input => input.type === "radio" && input.name === field)) continue;
    const options = single ? Array.from(inputs[0].options) : inputs;
    if (options.length < 2 || options.length > 16) continue;
    const choices = options.map(option => option.getAttribute("value"));
    if (choices.some(value => !value || !identifier.test(value)) || new Set(choices).size !== choices.length) continue;
    result.push({action, field, submit_label, choices});
  }
  // A second, unsupported POST to the same record may add another effect.
  // Never silently discard it and choose the remaining action.
  for (const form of result) unmatched.set(form.action,unmatched.get(form.action) - 1);
  return result.filter(form => unmatched.get(form.action) === 0);
}
