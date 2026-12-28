// Use the shell's fixed navigation label. Assignment titles, employee names
// and search queries must never end up in tab history.
const name = document.querySelector('meta[name="application-name"]')?.content;
const section = document.getElementById("page-name");
if (name && section) {
  const update = () => {
    const label = document.body.classList.contains("signed-out")
      ? "Sign in" : section.textContent.trim() || "Work desk";
    document.title = label + " | " + name;
  };
  const changes = new MutationObserver(update);
  changes.observe(section, {childList: true, characterData: true, subtree: true});
  changes.observe(document.body, {attributes: true, attributeFilter: ["class"]});
  update();
}
