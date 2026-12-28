// Columns are server snapshots, not a regrouping of the first list page.
// Only the detail view can take action on a task.
const names = {queued:"Queued", running:"In progress", waiting:"Waiting", review:"Needs review", finished:"Ended"};
const visible = {
  all: Object.keys(names), open: ["queued","running","waiting","review"],
  waiting: ["waiting"], review: ["review"], done: ["finished"], canceled: ["finished"]
};
function laneName(key, filter) {
  if (filter === "done") return "Done or closed";
  if (filter === "canceled") return "Canceled";
  return names[key];
}

export function taskLanes({root, node, api, button, taskButton, feedback, reload}) {
  let lanes = [], generation = 0, selected, showLane;
  function clear() {
    generation++;
    lanes = [];
    showLane = undefined;
    root.replaceChildren();
    root.removeAttribute("aria-busy");
  }
  function loading() {
    clear();
    root.setAttribute("aria-busy","true");
    root.append(node("p","Loading board…","task-loading"));
  }
  function moreButton(lane, query, ticket, snapshot, counts) {
    const label = laneName(lane.lane, query.get("filter"));
    const more = button("Show more", async () => {
      if (ticket !== generation || more.hasAttribute("aria-disabled")) return;
      const current = () => ticket === generation && more.isConnected;
      more.setAttribute("aria-disabled","true");
      more.textContent = "Loading…";
      const next = new URLSearchParams(query);
      next.set("lane",lane.lane);
      next.set("before",lane.next_before);
      try {
        const result = await api("/task-board/lanes?" + next);
        if (!current()) return;
        const page = result.lanes[0];
        // A task can move between columns while paging. Never show the same
        // assignment twice or silently mix a changed scope with old totals.
        const seen = new Set(lanes.flatMap(col => col.items.map(row => row.id)));
        if (result.snapshot !== snapshot || Object.keys(counts).some(key => result.counts[key] !== counts[key]) ||
            page.lane !== lane.lane || page.total !== lane.total ||
            page.items.some(row => seen.has(row.id)) || !page.items.length) {
          feedback.textContent = "Tasks changed. Refreshing the board.";
          reload(document.activeElement === more);
          return;
        }
        const start = lane.items.length;
        lane.items.push(...page.items);
        lane.next_before = page.next_before;
        const list = more.previousElementSibling;
        list.append(...page.items.map((row,i) => card(row,start+i,lane)));
        const focus = document.activeElement === more;
        if (lane.next_before) {
          more.textContent = "Show more";
          more.removeAttribute("aria-disabled");
        } else more.remove();
        // An earlier page can finish after the user focuses another column.
        if (list.getClientRects().length) {
          feedback.textContent = label + ": showing " + lane.items.length + " of " + lane.total;
        }
        if (focus) list.children[start].querySelector("button").focus();
      } catch (error) {
        if (!current()) return;
        const focus = document.activeElement === more;
        clear();
        root.append(node("p", error.message, "notice error"),button("Reload board",reload,"secondary"));
        if (focus) root.querySelector("button").focus();
      }
    },"more-cards");
    more.setAttribute("aria-label","Show more: " + label);
    return more;
  }
  function card(task,index,lane) {
    const item = node("li");
    const control = taskButton(task,index,lane.lane);
    control.dataset.task = task.id;
    if (lanes.length > 1) control.setAttribute("aria-keyshortcuts", "ArrowLeft ArrowRight");
    item.append(control);
    return item;
  }
  function render(page, query) {
    clear();
    const filter = query.get("filter");
    lanes = page.lanes.filter(col => visible[filter].includes(col.lane));
    const grid = node("div","","lane-grid");
    grid.dataset.scope = filter;
    const picker = node("select","","lane-picker");
    picker.setAttribute("aria-label","Board column");
    const active = lanes.find(c => c.lane === selected && c.total) || lanes.find(c => c.total) || lanes[0];
    if (lanes.length < 2 || active.lane !== selected) root.removeAttribute("data-focused");
    const nav = node("div","","lane-nav");
    nav.setAttribute("role","group");
    nav.setAttribute("aria-label","Board columns");
    const all = button("All columns", () => {
      root.removeAttribute("data-focused");
      (grid.querySelector("[data-selected] .lane-focus") || grid.querySelector(".lane-focus"))?.focus();
    },"secondary lane-all");
    const previous = button("", () => step(-1), "secondary lane-prev");
    const next = button("", () => step(1), "secondary lane-next");
    nav.append(all, previous, next, picker);
    function neighbor(direction) {
      const index = lanes.findIndex(c => c.lane === selected);
      for (let n = 1; n < lanes.length; n++) {
        const candidate = lanes[(index + n * direction + lanes.length) % lanes.length];
        if (candidate.total) return candidate;
      }
    }
    function choose(key) {
      selected = key;
      picker.value = key;
      for (const section of grid.children) section.toggleAttribute("data-selected",section.dataset.lane === key);
      for (const [target, direction] of [[previous,-1],[next,1]]) {
        const lane = neighbor(direction);
        target.hidden = !lane;
        target.title = (direction < 0 ? "Previous" : "Next") + " column" + (lane ? ": " + names[lane.lane] : "");
        target.setAttribute("aria-label",target.title);
      }
    }
    function switchTo(key) {
      choose(key);
      if (root.getBoundingClientRect().top < 0) root.scrollIntoView({block:"start"});
      const lane = lanes.find(item => item.lane === key);
      feedback.textContent = names[key] + ": showing " + lane.items.length + " of " + lane.total;
    }
    function step(direction) {
      const lane = neighbor(direction);
      if (lane) {
        switchTo(lane.lane);
        if (!neighbor(direction)) picker.focus();
      }
    }
    picker.onchange = () => switchTo(picker.value);
    // A short column may clamp the visible row. Keep the requested row
    // across consecutive arrows, but start again after another focus move.
    let preferredRow;
    grid.addEventListener("focusout", () => { preferredRow = undefined; });
    grid.addEventListener("pointerdown", () => { preferredRow = undefined; });
    // A lane switch is local to this authorized snapshot, including its
    // already loaded pages. Never synthesize a move or a new board request.
    grid.onkeydown = event => {
      if (lanes.length < 2 || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      const direction = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
      const origin = event.target.closest(".task-card,.lane-focus");
      if (!direction || !origin) return;
      const lane = neighbor(direction);
      if (!lane) return;
      event.preventDefault();
      const index = preferredRow ?? Array.from(origin.closest(".lane").querySelectorAll(".task-card")).indexOf(origin);
      choose(lane.lane);
      const column = grid.querySelector("[data-selected]");
      const cards = column.querySelectorAll(".task-card");
      const target = index < 0 ? column.querySelector(".lane-focus") : cards[Math.min(index,cards.length-1)];
      target.focus();
      preferredRow = index;
      target.scrollIntoView({block:"nearest",inline:"nearest"});
    };
    for (const lane of lanes) {
      const col = node("section","","lane");
      col.dataset.lane = lane.lane;
      picker.append(new Option(names[lane.lane] + " (" + lane.total.toLocaleString() + ")",lane.lane));
      col.addEventListener("focusin", () => choose(lane.lane));
      const heading = node("h2", laneName(lane.lane, filter));
      heading.id = "lane-" + lane.lane;
      heading.append(node("span",lane.total.toLocaleString(),"lane-count"));
      if (lanes.length > 1 && lane.total) {
        heading.setAttribute("aria-label", names[lane.lane] + ", " + lane.total.toLocaleString());
        const focus = button("", () => {
          root.setAttribute("data-focused","");
          switchTo(lane.lane);
          col.querySelector(".task-card").focus();
        },"lane-focus");
        focus.title = "Show only " + names[lane.lane];
        focus.setAttribute("aria-label",focus.title);
        focus.setAttribute("aria-keyshortcuts","ArrowLeft ArrowRight");
        heading.append(focus);
      }
      col.setAttribute("aria-labelledby",heading.id);
      const list = node("ul");
      list.append(...lane.items.map((task,index) => card(task,index,lane)));
      if (!lane.total) list.append(node("li","No tasks","lane-empty"));
      col.append(heading,list);
      if (lane.next_before) col.append(moreButton(lane,query,generation,page.snapshot,page.counts));
      grid.append(col);
    }
    if (lanes.length > 1) {
      showLane = choose;
      grid.setAttribute("role","group");
      grid.setAttribute("aria-label","Task columns");
      grid.setAttribute("aria-description","Use the left and right arrow keys to move between columns.");
      choose(active.lane);
      root.append(nav);
    }
    root.append(grid);
  }
  function restore(origin) {
    const cards = Array.from(root.querySelectorAll(".task-card"));
    const match = cards.find(b => b.dataset.task === origin.id);
    const same = cards.filter(b => b.closest(".lane").dataset.lane === origin.lane);
    const target = match || same[Math.min(origin.index,same.length-1)] || cards[0];
    if (target) showLane?.(target.closest(".lane").dataset.lane);
    return target;
  }
  return {clear:() => { selected = undefined; root.removeAttribute("data-focused"); clear(); }, loading, render, restore,
    tasks: () => lanes.flatMap(lane => lane.items)};
}
