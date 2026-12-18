export const testJob = "Rust application tests";

/** Only the designated job in this exact attempt can attest to the PR checkout. */
export function prCheckout(run, jobs) {
  const tests = jobs.filter((job) => job.name === testJob);
  if (tests.length !== 1) return;
  const [job] = tests;
  const legacy = "Check out source";
  const steps = job.steps.filter(
    (step) => step.name === legacy || step.name.startsWith("FleetIQ PR "),
  );
  if (
    steps.length !== 1 ||
    job.run_id !== run.id ||
    job.run_attempt !== run.run_attempt ||
    job.status !== "completed" ||
    job.conclusion !== "success" ||
    steps[0].status !== "completed" ||
    steps[0].conclusion !== "success"
  ) return;

  // Before #657 this entire machine-generated record was the run name.
  // New run names always start with "PR #" and cannot match the legacy form.
  const record = steps[0].name === legacy ? run.display_title : steps[0].name;
  const match =
    /^FleetIQ PR ([1-9][0-9]*) from ([0-9a-f]{40}) to (\S+) at ([0-9a-f]{40})$/.exec(record);
  if (match && match[2] === run.head_sha) {
    return { number: Number(match[1]), base: match[3], sha: match[4] };
  }
}
