import { runProbe, runProcesslessProbe } from './probe.js';

globalThis.probeResult = runProbe()
  .then(async (count) => {
    await runProcesslessProbe();
    return { ok: true, count };
  })
  .catch((error) => ({ ok: false, message: String(error) }));
