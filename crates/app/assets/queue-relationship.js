import { labelRoster } from "./employee-labels.js";

// A future preference is separate from a task transfer or a queue limit.
export function relationshipPanel({api, node, button, seat, current}) {
  const panel = node("details", "", "relationship-panel");
  const heading = node("summary", "Customer and project routing");
  const form = node("form"), kind = node("select"), code = node("input");
  const field = (caption, control) => {
    const label = node("label", caption);
    label.append(control);
    return label;
  };
  kind.add(new Option("Customer", "customer"));
  kind.add(new Option("Project", "project"));
  Object.assign(code, {required:true, maxLength:96, autocomplete:"off", spellcheck:false});
  const find = node("button", "Find assignment", "secondary");
  const codeField = field("Customer code", code);
  const destination = node("div", "", "relationship-choice");
  const note = node("p", "", "notice");
  note.setAttribute("role","status");
  note.tabIndex = -1;
  const path = "/assignment-queues/" + encodeURIComponent(seat.assignment_queue) + "/relationship";
  let serial = 0;
  const active = turn => serial === turn && panel.open && panel.isConnected && current();
  function reset() {
    serial++;
    destination.replaceChildren();
    note.textContent = "";
    note.classList.remove("error");
    find.disabled = code.disabled = kind.disabled = false;
    code.setCustomValidity("");
  }
  function typeChanged() {
    reset();
    const isCustomer = kind.value === "customer";
    codeField.firstChild.textContent = isCustomer ? "Customer code" : "Project code";
    code.placeholder = isCustomer ? "Example: ACME-17" : "Example: WEB-24";
    code.value = "";
  }
  function feedback(message, error = false) {
    note.classList.toggle("error",error);
    note.textContent = message;
    note.focus();
  }
  function fail(error, saving) {
    reset();
    feedback(error.status === 409 ? "The queue changed. Find the assignment again to review it."
      : [401,403,404].includes(error.status) ? "No assignment is available for this code in your queue."
      : saving ? "The change could not be confirmed. Look up the assignment again before trying to change it."
        : "Could not load the assignment. Try again.", true);
  }
  function choose(view, reference, turn) {
    labelRoster([...view.destinations, ...(view.owner ? [view.owner] : [])]);
    const name = employee => employee.label || employee.name;
    const old = view.owner ? name(view.owner) : "No longer in the queue";
    const selected = node("select");
    selected.add(new Option("Choose an AI employee",""));
    for (const employee of view.destinations) selected.add(new Option(name(employee),employee.id));
    const review = button("Review change", () => {
      const employee = view.destinations.find(e => e.id === selected.value);
      if (!active(turn) || !employee) return;
      const confirm = button("Confirm change", async () => {
        if (!active(turn) || confirm.disabled) return;
        confirm.disabled = cancel.disabled = kind.disabled = code.disabled = find.disabled = true;
        note.textContent = "Saving assignment...";
        try {
          const saved = await api(path, {method:"PUT",body:JSON.stringify({
            reference, destination:employee.id, expected_revision:view.revision
          })});
          if (!active(turn)) return;
          if (saved.queue_id !== seat.assignment_queue || saved.owner?.id !== employee.id) {
            fail({},true);
            return;
          }
          reset();
          feedback(name(employee) + " is now preferred for new work on " + reference.code + ".");
        } catch (error) { if (active(turn)) fail(error,true); }
      });
      const cancel = button("Back", () => {
        if (active(turn)) choose(view,reference,turn);
      }, "secondary");
      destination.replaceChildren(node("strong", "Change routing for " + reference.code + "?"),
        node("p", "From " + old + " to " + name(employee)),
        node("small", "Only new requests change. Open tasks and commitments keep their owners."),
        confirm, cancel);
      confirm.focus();
    });
    review.disabled = true;
    selected.onchange = () => { review.disabled = !selected.value; };
    destination.replaceChildren(node("p","Current preference: " + old));
    if (!view.destinations.length) {
      feedback("No other active AI employees are in this queue.");
      return;
    }
    destination.append(field("Prefer for new work",selected),review);
    selected.focus();
  }
  form.onsubmit = async event => {
    event.preventDefault();
    if (find.disabled || !current()) return;
    reset();
    const turn = serial, reference = {kind:kind.value, code:code.value.trim()};
    if (!/^[a-z0-9][a-z0-9._-]{0,95}$/i.test(reference.code)) {
      code.setCustomValidity("Start with a letter or number. Use only letters, numbers, dots, underscores or dashes.");
      code.reportValidity();
      return;
    }
    find.disabled = true;
    note.textContent = "Looking up the assignment...";
    try {
      const view = await api(path,{method:"POST",body:JSON.stringify(reference)});
      if (!active(turn)) return;
      find.disabled = false;
      note.textContent = "";
      if (view.queue_id !== seat.assignment_queue) return fail({},false);
      choose(view,reference,turn);
    } catch (error) { if (active(turn)) fail(error,false); }
  };
  kind.onchange = typeChanged;
  code.oninput = reset;
  panel.ontoggle = () => { if (!panel.open) { form.reset(); typeChanged(); } };
  typeChanged();
  form.append(field("Work for",kind),codeField,find);
  panel.append(heading, node("small", "Use the same code as the original request in this team queue."), form, note, destination);
  return panel;
}
