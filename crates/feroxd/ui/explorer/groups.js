// A folder that is sent is one line of the transfers window, which holds its files. This adds them up.

/** What the jobs of a group come to: how many are done, left or failed, and how many bytes. */
export function summarize(jobs) {
  const sum = { count: jobs.length, done: 0, failed: 0, active: 0, bytes: 0, sent: 0, state: "done" };
  for (const job of jobs) {
    sum.bytes += job.file.size;
    sum.sent += job.state === "done" ? job.file.size : Math.min(job.sent, job.file.size);
    if (job.state === "done") sum.done += 1;
    else if (job.state === "failed") sum.failed += 1;
    else sum.active += 1;
  }
  if (sum.active) sum.state = "sending";
  else if (sum.failed) sum.state = "failed";
  return sum;
}
