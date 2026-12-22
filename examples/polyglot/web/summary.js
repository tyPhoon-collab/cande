export const summarize = jobs => `${jobs.filter(job => !job.finished).length} pending`;
