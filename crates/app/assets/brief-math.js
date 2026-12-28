const operations = [
  ["multiply", "Multiply"], ["add", "Add"], ["subtract", "Subtract"],
  ["divide", "Divide"], ["days_between", "Days between dates"]
];

export function describeOperation(rule, facts) {
  const unit = rule.unit ? " " + rule.unit : "";
  const label = name => name.replaceAll("_", " ") + " (" + facts[name] + unit + ")";
  const left = label(rule.left), right = label(rule.right);
  if (rule.operator === "days_between") return "Calendar days from " + left + " to " + right;
  const verb = { multiply: "times", divide: "divided by", add: "plus", subtract: "minus" };
  return left + " " + verb[rule.operator] + " " + right + " at " + rule.places + " decimal places";
}

export function briefMath({ byId, node, briefField, edited }) {
  const specs = byId("brief-specs");
  const formulas = byId("brief-formulas");
  const add = byId("brief-add-formula");
  const hint = byId("brief-math-hint");
  const list = new Map();

  function eligible() {
    const dates = [], units = new Map();
    for (const row of specs.children) {
      const rule = row.querySelector(".brief-check").value;
      if (rule === "source_number") {
        const unit = row.querySelector(".brief-source-unit").value;
        if (!unit || (/^\p{Alphabetic}+$/u.test(unit) && new TextEncoder().encode(unit).length <= 32)) {
          units.set(row.dataset.field, unit);
        }
      }
      if (rule === "verbatim" && row.querySelector(".brief-kind").value === "date") {
        dates.push(row.dataset.field);
      }
    }
    const numbers = [...units.keys()];
    const untyped = numbers.filter(name => !units.get(name));
    const pairs = numbers.filter(a => numbers.some(b => b !== a && units.get(a) === units.get(b)));
    const fields = operation => operation === "days_between" ? dates
      : ["add","subtract"].includes(operation) ? pairs : untyped;
    return { units, fields, first:operations.find(([op]) => fields(op).length >= 2)?.[0] };
  }

  function resetOptions(select, names, units) {
    const before = select.value;
    const priorUnit = select.selectedOptions[0]?.dataset.unit;
    select.replaceChildren(new Option("Choose a field", ""));
    for (const name of names) {
      const unit = units.get(name) || "";
      const option = new Option(name.replaceAll("_", " ") + (unit ? " (" + unit + ")" : ""), name);
      option.dataset.unit = unit;
      select.add(option);
    }
    select.value = names.includes(before) && priorUnit === (units.get(before) || "") ? before : "";
    select.setCustomValidity("");
  }

  function refresh() {
    const { units, fields, first } = eligible();
    const enabled = byId("assignment-kind").value === "research";
    const available = !!first;
    const full = list.size >= 8 || list.size + specs.children.length >= 24;
    // Keep incomplete calculations reachable for repair or removal.
    byId("brief-math").hidden = !list.size && !available;
    add.disabled = !enabled || !available || full;
    const hasUnits = [...specs.querySelectorAll(".brief-source-unit")].some(unit => unit.value);
    hint.textContent = !available && hasUnits
      ? "To add or subtract, choose two numbers with the same printed unit."
      : !available
      ? "Choose Number in a source for two numbers, or Exact source text for two dates."
      : full ? "Each brief can contain 24 fields, including up to eight calculations."
        : "Select two checked fields. OpenEmployee calculates the result after checking both sources.";
    for (const [row, { left, right, operator, places, name, explain }] of list) {
      row.disabled = !enabled;
      const days = operator.value === "days_between";
      for (const item of operator.options) {
        item.disabled = fields(item.value).length < 2;
      }
      const options = fields(operator.value);
      resetOptions(left, options, units);
      resetOptions(right, options.filter(other => other !== left.value &&
        (!left.value || units.get(left.value) === units.get(other))), units);
      name.setCustomValidity("");
      places.disabled = days;
      places.parentElement.hidden = days;
      explain.textContent = days ? "Second date minus first date, in calendar days."
        : operator.value === "divide" ? "First value divided by second. A zero divisor needs review."
          : operator.value === "subtract" ? "First value minus second value."
            : "Round the final result only. Exact ties round to even.";
      if (units.get(left.value)) explain.textContent += " Result in " + units.get(left.value) + ".";
    }
  }

  function read(fields) {
    const names = new Set(fields.map(field => field.toLowerCase()));
    const derived = new Map();
    const { units } = eligible();
    for (const { name, operator, left, right, places } of list.values()) {
      const key = name.value.trim().replace(/\s+/g, "_");
      const duplicate = names.has(key.toLowerCase());
      name.setCustomValidity(!briefField.test(key) ? "Name this result using the same format as your fields."
        : duplicate ? "Choose a distinct result name."
          : fields.length + list.size > 24 ? "Remove a field or calculation to stay within 24 fields." : "");
      const unit = units.get(left.value);
      right.setCustomValidity(right.value && left.value === right.value ? "Choose a different second field."
        : left.value && right.value && unit !== units.get(right.value) ? "Choose fields with matching units." : "");
      names.add(key.toLowerCase());
      derived.set(key, { operator: operator.value, left: left.value, right: right.value,
        places: operator.value === "days_between" ? 0 : Number(places.value), ...(unit ? {unit} : {}) });
    }
    return derived;
  }

  add.onclick = () => {
    if (add.disabled) return;
    const row = node("fieldset");
    row.append(node("legend", "Calculated result"));
    const field = (label, tag) => {
      const wrapper = node("label", label);
      const control = node(tag);
      control.required = true;
      wrapper.append(control);
      row.append(wrapper);
      return control;
    };
    const name = field("Result name", "input");
    name.placeholder = "Line total";
    name.maxLength = 96;
    const operator = field("Operation", "select");
    for (const [key, title] of operations) operator.add(new Option(title, key));
    operator.value = eligible().first;
    const left = field("First field", "select"), right = field("Second field", "select");
    const places = field("Decimal places", "input");
    Object.assign(places, { type: "number", value: "2", min: "0", max: "18", step: "1" });
    const explain = node("small");
    const remove = node("button", "Remove calculation", "secondary");
    remove.type = "button";
    row.append(explain, remove);
    formulas.append(row);
    list.set(row, { name, operator, left, right, places, explain });
    remove.onclick = () => {
      list.delete(row);
      row.remove();
      edited();
      refresh();
      if (!add.disabled) add.focus();
      else byId("brief-fields").focus();
    };
    operator.onchange = left.onchange = refresh;
    row.oninput = () => {
      for (const formula of list.values()) {
        formula.name.setCustomValidity("");
        formula.right.setCustomValidity("");
      }
    };
    edited();
    refresh();
    name.focus();
  };
  specs.addEventListener("change", refresh);
  byId("brief-formats").addEventListener("invalid", () => {
    byId("brief-formats").open = true;
  }, true);
  return { read, refresh, clear() { formulas.replaceChildren(); list.clear(); } };
}
