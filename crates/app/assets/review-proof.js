// Community fallback for a proof-gated review. Enterprise replaces this
// asset with the managed-device check when that feature is installed.
export function reviewProof({ node, scope, button }) {
  const note = node("p",
    "Managed-device verification is available only in the Enterprise build.",
    "notice");
  note.setAttribute("role", "status");
  button.disabled = true;
  scope.after(note);
}
