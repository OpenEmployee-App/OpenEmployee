// A worksheet supplies teaching material only. Never carry the answer key,
// integration links, another employee's instructions or any setup choices.
const bytes = value => new TextEncoder().encode(value).length;
const validText = (value, max) => typeof value === "string" && value.trim() &&
  !value.includes("\0") && bytes(value) <= max;

export function exerciseJobs(data) {
  const invalid = () => { throw new Error("Choose a complete OpenEmployee team exercise with distinct employee names."); };
  if (data?.format !== "OpenEmployee team exercise 1" ||
      !validText(data.company, 160) || !validText(data.firstAssignment, 4096) ||
      !validText(data.owner, 2048) || !Array.isArray(data.employees) ||
      !data.employees.length || data.employees.length > 64 ||
      !Array.isArray(data.procedure) || data.procedure.length > 64) invalid();

  const names = new Set();
  const jobs = data.employees.map(person => {
    if (!validText(person?.name, 160) || !validText(person.role, 160) ||
        /[\r\n]/.test(person.name + person.role) ||
        !validText(person.jobDescription, 8192) || !validText(person.authority, 4096)) invalid();
    const key = person.name.trim().normalize("NFKC").toLowerCase();
    if (names.has(key)) invalid();
    names.add(key);
    return { name: person.name, title: person.role, inputs: [
      {kind:"job_description", text:person.jobDescription},
      {kind:"responsibility", text:person.authority + "\n" + data.owner},
      {kind:"goal", text:"Example team assignment: " + data.firstAssignment},
    ] };
  });
  for (const step of data.procedure) {
    const job = jobs.find(item => item.name === step?.owner);
    if (!job || !validText(step.goal, 4096) || !Array.isArray(step.deliverables) ||
        step.deliverables.length > 16 || step.deliverables.some(d => !validText(d, 512))) invalid();
    const results = step.deliverables.length ? "\nDeliver: " + step.deliverables.join("; ") : "";
    job.inputs.push({kind:"workflow", text:step.goal + results});
  }
  for (const job of jobs) {
    if (job.inputs.length > 24 || bytes(JSON.stringify(job)) > 44 * 1024) invalid();
  }
  return jobs;
}
