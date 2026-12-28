const reasons = {
  checkpoint: "A change is still in progress. Check the task again when it finishes.",
  handoff: "Resolve the outstanding handoff before changing models.",
  not_configured: "No alternative is configured for this AI employee.",
  unavailable: "The other model is unavailable.",
  replay_required: "The other model needs a passing practice run for this role.",
  access: "The other model cannot use the information this task needs."
};

export function modelRecovery({api, node, current, result, pendingRequests, contents, open, saved}) {
  const {task, pinned_model} = result;
  const path = "/tasks/" + encodeURIComponent(task.id);
  const panel = node("div", "", "model-recovery");
  const active = () => current() && panel.isConnected;
  const action = (label, handler, style = "secondary") => {
    const b = node("button", label, style);
    b.type = "button";
    b.onclick = () => {
      if (active() && b.isConnected && !pendingRequests.has(task.id)) handler();
    };
    return b;
  };
  const start = action("Review model options", load);
  panel.append(start);

  function message(text, error = false) {
    const info = node("p", text, error ? "notice error" : "notice");
    info.tabIndex = -1;
    info.setAttribute("role", error ? "alert" : "status");
    return info;
  }

  function failed(error, writing) {
    if (!active()) return;
    const denied = [401,403,404].includes(error.status);
    const text = denied ? "The task or your access changed."
      : error.status === 409 ? "The task or model settings changed. Check the current task."
      : writing ? "The change could not be confirmed. Check the task before trying again."
      : "Model options could not be loaded.";
    const info = message(text, true);
    const check = action("Check current task", () => open(task.id));
    panel.replaceChildren(info, check);
    if (denied) contents.replaceChildren(panel);
    info.focus();
  }

  async function load() {
    const loading = message("Checking available models...");
    panel.replaceChildren(loading);
    loading.focus();
    let options;
    try { options = await api(path + "/model-recovery"); }
    catch (error) { return failed(error, false); }
    if (!active()) return;
    if (options.task_id !== task.id || options.revision !== task.revision ||
        options.current?.id !== pinned_model) return failed({status:409}, false);
    show(options);
  }

  function show({current: pin, alternative, blocked}) {
    const switchable = !blocked && alternative && alternative.id !== pin.id;
    const area = node("section", "", "recovery-options");
    const currentName = node("bdi", pin.label);
    const heading = node("h4", "Current model");
    heading.tabIndex = -1;
    area.append(heading, currentName);
    const buttons = node("div", "", "recovery-actions");
    const close = action("Close options", () => { panel.replaceChildren(start); start.focus(); }, "quiet");
    const checkUsage = result.wait?.kind === "usage_unavailable" && result.wait.dispatch_attempted !== false;
    const notice = node("p", checkUsage
      ? "Retrying can incur a second charge."
      : "A retry can start a billable request. Earlier reservations still count.");
    notice.id = "model-retry-cost";
    if (!["checkpoint","handoff"].includes(blocked)) {
      const retry = action("Retry current model", () => submit(null));
      retry.setAttribute("aria-describedby", notice.id);
      buttons.append(retry);
    }
    if (switchable) {
      const next = node("div", "", "recovery-alternative");
      next.append(node("h4", alternative.kind === "backup" ? "Backup model" : "Primary model"),
        node("bdi", alternative.label));
      const review = action("Review switch", () => {
        const note = node("p", "The new model will plan this task again. Earlier charges and completed actions stay on record.");
        const confirm = node("h4", "Switch models and retry?");
        confirm.tabIndex = -1;
        const controls = node("div", "", "recovery-actions");
        const change = action("Switch and retry", () => submit(alternative), "");
        change.setAttribute("aria-describedby", notice.id);
        controls.append(action("Cancel", () => { area.replaceChildren(heading, currentName, next, notice, buttons); review.focus(); }),
          change);
        area.replaceChildren(confirm, heading, currentName, next, note, notice, controls);
        confirm.focus();
      }, "");
      area.append(next);
      buttons.append(review);
    } else {
      area.append(node("p", reasons[blocked] || "There is no verified alternative for this task."));
    }
    buttons.append(close);
    if (buttons.childElementCount > 1) area.append(notice);
    area.append(buttons);
    panel.replaceChildren(area);
    heading.focus();
  }

  async function submit(alternative) {
    const body = {revision:task.revision};
    if (alternative) Object.assign(body, {model:alternative.id, expected_model:pinned_model});
    const pending = message(alternative ? "Switching models..." : "Requesting a retry...");
    panel.replaceChildren(pending);
    pending.focus();
    const write = api(path + (alternative ? "/restart-model" : "/retry"), {
      method:"POST", body:JSON.stringify(body)
    });
    pendingRequests.set(task.id, write);
    try { await write; }
    catch (error) { return failed(error, true); }
    finally {
      if (pendingRequests.get(task.id) === write) pendingRequests.delete(task.id);
    }
    if (active()) await saved(task.id, alternative
      ? "Model changed. The task returned to the queue."
      : "Retry requested with the current model.");
  }
  return panel;
}
