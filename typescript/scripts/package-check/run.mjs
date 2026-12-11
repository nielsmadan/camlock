import { runProbe } from './probe.js';

const count = await runProbe();
console.log(`probe ok: ${count} requests`);
