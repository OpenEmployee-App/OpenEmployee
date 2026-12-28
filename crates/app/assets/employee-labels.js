// Only add an identifier when names could be confused. Imported employees
// can share both a UUID prefix and a long tail.
export function labelRoster(items) {
  const groups = new Map();
  for (const seat of items) {
    const name = seat.name.normalize("NFKC").trim().replace(/\s+/g, " ").toLowerCase();
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name).push(seat);
  }
  for (const matches of groups.values()) {
    if (matches.length === 1) continue;
    let size = 6;
    while (size < 36 && new Set(matches.map(s => s.id.slice(-size))).size < matches.length) size += 2;
    for (const seat of matches) {
      seat.reference = seat.id.slice(-size);
      seat.label = seat.role
        ? seat.name + " · " + seat.role.replace(/[-_]+/g, " ") + " · " + seat.reference
        : seat.reference + " · " + seat.name;
    }
  }
  return items;
}

// Use the full authorized list before filtering by team, text or page. A
// workbook keeps its reference when its revision advances.
export function labelInterviews(items) {
  return labelRoster(items.map(item => ({...item, name:item.title})));
}
