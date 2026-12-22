import { summarize } from './summary.js';
import { jobs } from './data.js';

export function App() {
  return <section><h1>Job dashboard</h1><p>{summarize(jobs)}</p></section>;
}
