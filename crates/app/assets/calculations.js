// Numeric operands are opaque source positions, not values the browser can edit.
export function calculationDesk({ node, button, field, input, option, read, send, run,
  active, search, results, side, profile, question, prepareBrief }) {
  const panel = node("section", "", "calculation");
  panel.hidden = true;
  panel.tabIndex = -1;
  panel.setAttribute("aria-label", "Evidence calculation");
  search.insertBefore(panel, results);
  const sources = node("div", "", "calculation-rows");
  const picks = new Map(), available = new Map(), context = new Set();
  const work = node("div", "", "calculation-work");
  const review = node("div", "", "calculation-review");
  let generation = 0;
  const chosen = node("ol", "", "calculation-picks");
  const count = node("small", "Select one or more source values.");
  count.setAttribute("aria-live", "polite");
  const method = node("select"), places = input();
  for (const [value, label] of Object.entries({
    sum:"Sum", average:"Average", minimum:"Minimum", maximum:"Maximum", count:"Count",
    subtract:"First minus second", multiply:"Multiply", divide:"First divided by second",
    absolute:"Absolute value (magnitude)",
    ratio:"Ratio (first ÷ second)", percent:"First as a percent of second",
    percentage_change:"Percent change (new, starting)", percentage_points:"Percentage points (first minus second)",
    greater:"First greater than second", equal:"Equal values"
  })) method.append(option(value, label));
  Object.assign(places, { type:"number", min:0, max:18, step:1, value:2 });
  const heading = node("div", "", "calculation-head");
  const title = node("div");
  title.append(node("p","EVIDENCE / CALCULATIONS","eyebrow"), node("h2","Work with source values"));
  heading.append(title,button("Close calculations", close));
  const controls = node("div", "", "calculation-controls");
  const lookup = node("details", "", "calculation-table");
  const query = node("textarea");
  Object.assign(query, { rows:2, maxLength:512, autocomplete:"off",
    placeholder:"What was freight in kg for 2026?" });
  const match = button("Find values", () => run(findValues));
  const local = node("div", "", "calculation-controls calculation-lookup");
  local.append(field("Table question", query), match);
  const examples = node("details", "", "calculation-examples");
  const list = node("ul");
  list.append(node("li", "How did freight in kg change from 2025 to 2026?"),
    node("li", "What percentage of revenue was retail in 2026?"),
    node("li", "Compare returns to deliveries as a ratio in items for 2026?"),
    node("li", "Compare retail to revenue as a percentage in USD for FY2026?"),
    node("li", "What was the percentage change in freight in kg from 2025 to 2026?"),
    node("li", "How many percentage points did retention change from Q1 2026 to Q2 2026?"));
  examples.append(node("summary", "Example questions"), list);
  lookup.append(node("summary", "Ask about this table"), local,
    node("small", "Use the table’s measure, unit and periods. Checked locally without a model."), examples);
  lookup.hidden = true;
  query.oninput = update;
  query.onkeydown = event => {
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      if (!match.disabled) run(findValues);
    }
  };
  const manual = button("Review formula", () => run(preview), "");
  const suggested = button("Ask model for formula", () => run(suggest));
  const pairHint = node("p");
  pairHint.setAttribute("role","status");
  pairHint.hidden = true;
  const clear = button("Clear selection", () => {
    for (const control of sources.querySelectorAll("[aria-pressed=true]")) control.setAttribute("aria-pressed","false");
    picks.clear();
    update();
  });
  controls.append(field("Calculation", method), field("Decimal places", places), manual, clear);
  const guide = node("details", "", "calculation-help");
  const formulaSource = node("select");
  formulaSource.append(option("model", "Selected model"), option("table", "Exact table only (no model call)"));
  const sourceHint = node("p");
  sourceHint.setAttribute("role", "status");
  formulaSource.onchange = update;
  const rateFormat = node("select");
  rateFormat.append(option("as_requested", "Use the question’s units"), option("decimal", "Decimal rate (8% = 0.08)"));
  rateFormat.onchange = update;
  guide.append(node("summary","Suggest from selected rows"),
    node("p","Choose a profile in Answer with and enter your question in the search box."),
    field("Formula source", formulaSource), sourceHint,
    field("Percentage shares and changes", rateFormat),
    pairHint, suggested);
  work.append(count, chosen, controls, guide);
  panel.append(heading, lookup, sources, work, review);
  side.append(button("Calculation history", () => run(history)));

  function close() {
    panel.hidden = true;
    picks.clear(); available.clear(); context.clear();
    rateFormat.value = "as_requested";
    query.value = "";
    lookup.open = false;
    sources.replaceChildren();
    review.replaceChildren();
    update();
    question.focus();
  }
  const needScale = item => !/[%\u066a]/.test(item.text);
  function missingScale() {
    return method.value === "percentage_points" && [...picks.values()].some(item =>
      needScale(item) && !item.scale);
  }
  function update() {
    generation++;
    const tableOnly = formulaSource.value === "table";
    suggested.textContent = tableOnly ? "Calculate locally" : "Ask model for formula";
    sourceHint.textContent = tableOnly
      ? "Include every row and the heading from one table. No rows go to a model, even if the calculation fails."
      : "The selected model will receive your question and the checked rows.";
    review.replaceChildren();
    chosen.replaceChildren();
    for (const [, selected] of picks) {
      const li = node("li");
      li.append(node("strong",selected.text),node("small",selected.where));
      if (method.value === "percentage_points" && picks.size === 2 && needScale(selected)) {
        if (selected.text.includes("$")) {
          li.append(node("small", "Choose a rate instead of an amount of money."));
        } else {
          const scale = node("select");
          scale.append(option("", "Choose the source scale"),
            option("hundred", "Percent (8 means 8%)"), option("one", "Fraction (0.08 means 8%)"));
          scale.value = selected.scale || "";
          scale.onchange = () => {
            selected.scale = scale.value;
            generation++;
            review.replaceChildren();
            manual.disabled = missingScale();
          };
          li.append(field(chosen.children.length ? "Second rate scale" : "First rate scale", scale));
        }
      }
      chosen.append(li);
    }
    count.textContent = picks.size ? picks.size + " selected, in order" : "Choose source values in the order you want to use them.";
    if (method.value === "percentage_points") {
      count.textContent = "First minus second. For signed change, choose the new rate first, then the starting rate.";
    }
    manual.disabled = !picks.size || missingScale();
    clear.disabled = !picks.size;
    const missing = [...context].some(id => {
      const marker = available.get(id)?.passage.precedence;
      return marker?.status === "superseded" && !context.has(marker.peer);
    });
    pairHint.hidden = !missing;
    pairHint.textContent = missing ? "Include the governing passage for comparison, or deselect the superseded row." : "";
    suggested.disabled = !context.size || missing;
    lookup.hidden = !tableAnchor();
    match.disabled = lookup.hidden || !query.value.trim();
  }
  method.onchange = update;
  places.oninput = update;
  question.addEventListener("input", update);
  profile.addEventListener("change", update);
  function precision() {
    if (!places.reportValidity()) throw new Error("Use 0 to 18 decimal places.");
    return Number(places.value);
  }

  function addRows(rows) {
    for (const { passage, numbers, cells, incomplete } of rows) {
      if (available.has(passage.citation_id)) continue;
      const line = node("section", "", "calculation-row");
      const box = input(false);
      available.set(passage.citation_id, { passage, box, numbers, cells });
      box.type = "checkbox";
      box.autocomplete = "off";
      box.onchange = () => {
        if (box.checked) context.add(passage.citation_id);
        else context.delete(passage.citation_id);
        update();
      };
      const marker = passage.precedence;
      const where = (marker ? (marker.status === "governing" ? "Governing: " : "Superseded: ") : "") +
        passage.title + " / " + passage.locator;
      line.append(node("small",where), node("p",passage.excerpt), field("Include this row in the suggestion", box));
      if (marker?.status === "superseded") {
        line.append(button("Show governing passage", () => run(async () => {
          const page = await read("citations/" + marker.peer + "/numbers?exact=true");
          if (!active() || !line.isConnected) return;
          const current = page.rows[0]?.passage;
          const shown = available.get(marker.peer)?.passage;
          if (current?.precedence?.status !== "governing" || current.precedence.peer !== passage.citation_id ||
              current.precedence.decision_id !== marker.decision_id || (shown && shown.precedence?.decision_id !== marker.decision_id)) {
            throw new Error("The source decision changed. Close calculations and check the passages again.");
          }
          addRows(page.rows);
          available.get(marker.peer).box.focus();
        })));
      }
      const values = node("div", "", "calculation-values");
      for (const [index, value] of numbers.entries()) {
        const key = passage.citation_id + ":" + value.offset;
        const cell = cells?.[index];
        const location = cell ? where + " / " + cell : where;
        const mark = button(value.raw, () => {
          if (picks.has(key)) picks.delete(key);
          else if (picks.size < 128) picks.set(key,{ text:value.raw, where:location, cell,
            ref:{citation_id:passage.citation_id,offset:value.offset} });
          mark.setAttribute("aria-pressed", String(picks.has(key)));
          update();
        });
        mark.setAttribute("aria-pressed","false");
        if (cell) mark.prepend(node("span",cell,"calculation-cell"));
        mark.setAttribute("aria-label", value.raw + ", value " + (index+1) + " in " + location);
        values.append(mark);
      }
      if (incomplete) line.append(node("small","Some numbers are part of a larger expression. Only complete quantities can be selected."));
      line.append(values);
      sources.append(line);
    }
  }

  async function load(id, more, previous) {
    const page = await read("citations/" + id + "/numbers" + (more == null ? "" : "?after=" + more));
    if (!active()) return;
    if (previous) previous.remove();
    panel.hidden = false;
    work.hidden = false;
    sources.hidden = false;
    addRows(page.rows);
    if (page.next != null) {
      const next = button("More rows", () => run(() => load(id, page.next, next)));
      sources.append(next);
    }
    update();
    panel.focus();
  }

  async function preview() {
    const current = ++generation;
    const inputs = [...picks.values()].map(item => item.ref);
    const unitOperator = {ratio:"divide", percent:"divide", percentage_points:"subtract"}[method.value];
    const binary = unitOperator || ["multiply","subtract","divide","greater","equal","percentage_change"].includes(method.value);
    if (binary && inputs.length !== 2) throw new Error("Select exactly two values in order.");
    if (method.value === "absolute" && inputs.length !== 1) throw new Error("Select one signed value.");
    if (missingScale()) throw new Error("Choose each rate's printed scale first.");
    const steps = [];
    const args = [...picks.values()].map((item, input) => {
      if (method.value !== "percentage_points" || !needScale(item)) return {input};
      const step = steps.length;
      steps.push({operator:"divide", arguments:[{input},{constant:item.scale}]});
      return {step};
    });
    steps.push({operator:unitOperator || method.value, arguments:args});
    const configuration = { inputs, formula:{ places:precision(), steps } };
    if (unitOperator) {
      configuration.output_unit = method.value;
      if (method.value !== "ratio") configuration.formula.steps.push({
        operator:"multiply", arguments:[{step:steps.length-1},{constant:"hundred"}]
      });
    }
    const columnRows = new Set();
    for (const {cell, ref} of picks.values()) {
      if (!cell) continue;
      const p = available.get(ref.citation_id).passage;
      if (p.locator.startsWith("Row 1 / ")) continue;
      const candidates = [...available.values()].filter(({passage:h}) =>
        h.locator === p.locator.replace(/^Row [0-9]+ /, "Row 1 ") &&
        h.object_id === p.object_id && h.collection_id === p.collection_id && h.revision === p.revision &&
        h.binding === p.binding && h.generation === p.generation && h.source_revision === p.source_revision);
      if (candidates.length === 1) columnRows.add(candidates[0].passage.citation_id);
    }
    if (columnRows.size) configuration.column_rows = [...columnRows];
    const draft = await send("calculations",{ request_id:crypto.randomUUID(), specification:configuration });
    if (active() && current === generation) display(draft);
  }

  async function suggest() {
    if (!profile.value || !question.value.trim()) throw new Error("Choose a profile in Answer with and enter a question in the search box.");
    if (context.size > 64) throw new Error("Select at most 64 rows.");
    const current = ++generation;
    const [model,team] = profile.value.split(":");
    const response = await send("calculations/suggest",{ request_id:crypto.randomUUID(), profile:model,
      ...(formulaSource.value === "table" ? {local_table_only:true} : {}),
      ...(rateFormat.value === "decimal" ? {rate_format:"decimal"} : {}),
      team:team || null, citations:[...context], question:question.value.trim(), places:precision() });
    if (!active() || current !== generation) return;
    review.replaceChildren();
    if (response.insufficient) return "These rows do not identify a clear formula. Check the measure, units and period, or choose the values manually.";
    display(response.review);
  }

  function tableAnchor() {
    const rows = [...available.values()].map(item => item.passage);
    const first = rows.find(row => row.locator.startsWith("Row 1 / A:"));
    if (!first || !rows.every(row => row.object_id === first.object_id &&
      row.revision === first.revision && row.binding === first.binding && row.generation === first.generation)) return null;
    return first.citation_id;
  }

  async function findValues() {
    const citation = tableAnchor();
    if (!citation || !query.value.trim()) return;
    const current = ++generation;
    review.replaceChildren();
    try {
      const draft = await send("calculations/table", {
        request_id:crypto.randomUUID(), citation_id:citation, question:query.value.trim().replace(/[\r\n]+/g," "), places:precision()
      });
      if (active() && generation === current) display(draft);
    } catch (error) {
      if (active() && [401,403,404,409,410].includes(error.status)) close();
      throw error;
    }
  }

  function highlight(excerpt, number) {
    const p = node("p");
    // The API identifies a byte span, even when a row repeats the same amount.
    const bytes = new TextEncoder().encode(excerpt);
    const decoder = new TextDecoder("utf-8", {ignoreBOM:true});
    const start = number.offset, end = start + new TextEncoder().encode(number.raw).length;
    if (decoder.decode(bytes.slice(start,end)) !== number.raw) {
      throw new Error("This value does not match the current source. Open the source again.");
    }
    p.append(decoder.decode(bytes.slice(0,start)), node("mark",number.raw), decoder.decode(bytes.slice(end)));
    return p;
  }

  // Source decimals and percentages terminate. Keep every digit instead of
  // rounding an accounting credit or a rate to the result's precision.
  function interpreted(number) {
    if (!/[()%\u0660-\u0669\u066a\u06f0-\u06f9]/.test(number.raw)) return "";
    return "Uses " + unrounded(number);
  }
  function unrounded(number) {
    let n = BigInt(number.numerator), d = BigInt(number.denominator);
    const sign = n < 0n ? "-" : "";
    if (n < 0n) n = -n;
    let value = String(n / d), rest = n % d;
    if (rest) value += ".";
    while (rest && value.length < 110) {
      rest *= 10n;
      value += String(rest / d);
      rest %= d;
    }
    return rest ? number.numerator + "/" + number.denominator : sign + value;
  }

  function display(draft, proof = null) {
    const shown = ++generation;
    const steps = proof?.steps ?? draft.preview_steps;
    const formula = draft.specification.formula.steps;
    const relative = formula.at(-1)?.operator === "percentage_change";
    const decimalChange = formula.at(-1)?.operator === "relative_change";
    const unit = draft.specification.output_unit;
    const points = unit === "percentage_points";
    const suffix = points ? " pp" : (relative || unit === "percent") ? "%" : "";
    const unitName = relative ? "Percentage change"
      : decimalChange ? "Relative change (decimal rate)"
      : {ratio:"Ratio", percent:"Percentage", percentage_points:"Percentage-point difference"}[unit];
    const exactRates = points || unit === "percent";
    // Follow the actual step reference: scaling need not immediately follow
    // the value it uses, and a multiplier alone does not identify a unit.
    const scaledSteps = new Set();
    for (const [index, {operator, arguments: args}] of formula.entries()) {
      if (!["multiply", "divide"].includes(operator) ||
          !args.some(arg => ["hundred", "thousand", "million", "billion"].includes(arg.constant))) continue;
      scaledSteps.add(index);
      for (const arg of args) if (arg.step != null) scaledSteps.add(arg.step);
    }
    const result = (step, index) => {
      if (step.type === "boolean") return step.value ? "Yes" : "No";
      if (index === -1 || index === formula.length - 1) return step.display + suffix;
      if (exactRates) return unrounded(step);
      if (scaledSteps.has(index)) {
        // Keep the usual fixed places when they already express the exact amount.
        const scale = 10n ** BigInt(draft.specification.formula.places);
        if (BigInt(step.numerator) * scale % BigInt(step.denominator)) return unrounded(step);
      }
      return step.display;
    };
    const operand = arg => arg.input != null ? draft.evidence[arg.input].number.raw
      : arg.step != null ? "Step " + (arg.step+1) : arg.constant;
    const symbols = {add:"+",subtract:"−",multiply:"×",divide:"÷",greater:">",equal:"="};
    const labels = {sum:"Sum",average:"Average",minimum:"Lowest",maximum:"Highest",count:"Count",absolute:"Absolute value"};
    review.replaceChildren();
    review.tabIndex = -1;
    const heading = node("h3", proof ? "Confirmed result" : "Review the exact calculation");
    const answer = node("div","","calculation-answer");
    answer.append(heading);
    if (unitName) answer.append(node("small", unitName));
    if (steps?.length) {
      const output = node("output", result(steps.at(-1), -1));
      output.setAttribute("aria-label", proof ? "Confirmed result" : "Proposed result");
      answer.append(output);
    }
    review.append(answer);
    if (proof) {
      answer.append(node("small", "Confirmed " + new Date(proof.approved_at).toLocaleString()));
    } else {
      answer.append(node("small", "Not confirmed. Check the periods, units and order before " + new Date(draft.expires_at).toLocaleTimeString() + "."));
    }
    const references = [], repeated = [];
    const identifier = (label, value) => {
      const item = node("details", "", "calculation-id");
      item.append(node("summary", label), node("code", value));
      return item;
    };
    for (const [index, item] of draft.evidence.entries()) {
      const row = node("details"), pin = item.passage;
      // A period or multiplier may be beside the amount in the same row.
      if ((relative || decimalChange || unit) && draft.evidence.length === 2) row.open = true;
      const cell = draft.cells?.[index];
      const title = node("summary", "Value " + (index+1) + ": " + item.number.raw +
        " / " + pin.title + " / " + pin.locator +
        (pin.precedence ? " / " + pin.precedence.status : ""));
      if (cell) title.prepend(node("span", cell, "calculation-cell"), " ");
      const column = draft.columns?.[index];
      const context = [];
      if (cell && !/^A\d+$/.test(cell)) {
        const label = pin.excerpt.split("\t",1)[0].slice(3).trim();
        if (label) context.push(label);
      }
      if (column) context.push(column.address + ": " + (column.text || "Blank"));
      else if (cell && !/^[A-Z]+1$/.test(cell)) context.push("No first row supplied");
      const meaning = interpreted(item.number);
      if (meaning) context.push(meaning);
      if (context.length) {
        const labels = node("small", "", "quantity-context");
        for (const label of context) {
          if (labels.childNodes.length) labels.append(" · ");
          labels.append(node("bdi", label));
        }
        title.append(labels);
      }
      const same = n => n.numerator === item.number.numerator && n.denominator === item.number.denominator;
      const duplicate = available.get(pin.citation_id)?.numbers.some(n => n.offset !== item.number.offset && same(n)) ||
        draft.evidence.some((other,j) => index !== j && same(other.number));
      if (!proof && duplicate) {
        repeated.push("Value " + (index+1) + (cell ? " / " + cell : "") +
          (column?.text ? " · " + column.text : ""));
        row.open = true;
      }
      const version = pin.source_revision.length > 32
        ? identifier("Source version", pin.source_revision)
        : node("small", "Source version: " + pin.source_revision);
      row.append(title, highlight(pin.excerpt,item.number), version);
      references.push({row,title,cell,column});
      review.append(row);
    }
    const list = node("ol", "", "calculation-steps");
    // A step may be reused on both sides. Resolve each once, keeping the
    // original operand positions separate even when amounts match.
    const dependencies = [];
    const origins = arg => arg.input != null ? [arg.input] : arg.step != null ? dependencies[arg.step] : [];
    formula.forEach((step, index) => {
      const args = step.arguments.map(operand);
      const conversion = (points || unit === "percent") && index === formula.length - 1;
      const inputScale = points && step.operator === "divide" && step.arguments[0].input != null &&
        formula.at(-2).arguments.some(arg => arg.step === index) && step.arguments[1].constant;
      const equation = conversion ? args[0] + " × 100"
        : inputScale === "hundred" ? "Percent value: " + args[0] + " ÷ 100"
        : inputScale === "one" ? "Decimal fraction: " + args[0]
        : ["percentage_change","relative_change"].includes(step.operator)
        ? "(" + args[0] + " − " + args[1] + ") ÷ " + args[1] + (relative ? " × 100" : "")
        : symbols[step.operator] ? args.join(" " + symbols[step.operator] + " ")
        : labels[step.operator] + " of " + args.join(", ");
      const row = node("li",equation);
      if (steps?.[index]) row.append(node("strong", " → " + result(steps[index], index)));
      dependencies.push([...new Set(step.arguments.flatMap(origins))]);
      const quantityStep = index === formula.length - (points || unit === "percent" ? 2 : 1);
      const sideNames = points && quantityStep ? ["First rate", "Rate subtracted"]
        : step.operator === "divide" ? ["Numerator", "Denominator"]
        : ["percentage_change","relative_change"].includes(step.operator) ? ["New amount", "Starting amount"] : null;
      function addTrace(name, inputs) {
        if (!inputs.length) return;
        const trace = node("div", "", "calculation-trace");
        trace.setAttribute("role", "group");
        trace.setAttribute("aria-label", name + " for step " + (index + 1));
        trace.append(node("small", name));
        for (const input of inputs) {
          const reference = references[input], label = "Value " + (input+1);
          const source = draft.evidence[input];
          const address = reference.cell || label;
          // Use only row-one evidence bound to this preview or saved proof.
          const heading = reference.column?.text.trim();
          const link = button("", () => {
            if (!active() || generation !== shown) return;
            reference.row.open = true;
            reference.title.focus();
            reference.title.scrollIntoView({block:"nearest"});
          });
          link.append(node("bdi", address, "trace-address"));
          if (heading) link.append(node("bdi", heading, "trace-field"));
          link.append(node("bdi", source.number.raw, "trace-amount"));
          link.setAttribute("aria-label", "Check " + address + (heading ? ", " + heading : "") +
            ": " + source.number.raw + " in " + source.passage.title + " / " + source.passage.locator);
          trace.append(link);
        }
        row.append(trace);
      }
      if (sideNames && quantityStep && (unit || decimalChange || step.arguments.some(arg => arg.step != null))) {
        row.classList.add("calculation-ratio");
        step.arguments.forEach((arg, position) => addTrace(sideNames[position], origins(arg)));
      } else {
        addTrace("Sources", [...new Set(step.arguments.flatMap(arg => arg.input == null ? [] : [arg.input]))]);
      }
      list.append(row);
    });
    review.append(list, node("small", (exactRates || scaledSteps.size ? "Final result shown to " : "Shown to ") +
      draft.specification.formula.places + " decimal places. Each step uses the full value."));

    if (proof) {
      review.append(identifier("Proof fingerprint", proof.digest));
      review.append(button("Use in research brief", () => run(async () => {
        const current = await read("calculations/" + draft.id);
        if (!active() || !heading.isConnected || current.digest !== proof.digest) return;
        prepareBrief({id:draft.id, digest:proof.digest, percentage:Boolean(suffix),
          outputUnit:decimalChange ? "ratio" : unit});
      }), ""));
      review.append(button("Download proof", () => run(async () => {
        const current = await read("calculations/" + draft.id);
        if (!active() || current.digest !== proof.digest) return;
        const url = URL.createObjectURL(new Blob([JSON.stringify(current, null, 2)], { type:"application/json" }));
        const link = node("a", "Download calculation");
        link.href = url;
        link.download = "calculation-" + draft.id + ".json";
        link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
      })));
    } else {
      const confirm = button("Confirm calculation", () => run(async () => {
        if (!active() || generation !== shown || !confirm.isConnected || confirm.disabled) return;
        review.replaceChildren();
        const current = await send("calculations/" + draft.id + "/approve", { digest:draft.digest });
        if (active() && generation === shown) display(current.review, current);
        return "Confirmed. Opening this proof again checks every source.";
      }), "");
      if (repeated.length) {
        const check = input(false);
        check.type = "checkbox";
        check.autocomplete = "off";
        confirm.disabled = true;
        check.onchange = () => { confirm.disabled = !check.checked; };
        const note = node("label","","quantity-check");
        const copy = node("span");
        copy.append(node("strong","The same amount appears more than once."),
          node("span","I checked " + repeated.join("; ")));
        note.append(copy,check);
        review.append(note);
      }
      review.append(confirm);
    }
    review.focus();
  }

  async function history() {
    close();
    const latest = await read("calculations");
    if (!active()) return;
    panel.hidden = false;
    work.hidden = true;
    sources.hidden = true;
    const list = node("div","","calculation-recent");
    list.append(node("h3", "Recent calculations"));
    if (!latest.items.length) list.append(node("p", "No calculations confirmed yet."));
    for (const item of latest.items) {
      list.append(button(new Date(item.approved_at).toLocaleString() + " / " + item.id.slice(0,8), () => run(async () => {
        review.replaceChildren();
        const current = await read("calculations/" + item.id);
        if (active()) display(current.review, current);
      })));
    }
    review.replaceChildren(list);
    panel.focus();
  }

  return id => button("Calculate from source", () => run(() => load(id)));
}
