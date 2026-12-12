import { runProbe, runProcesslessProbe } from './probe.js';

globalThis.probeResult = runProbe()
  .then(async () => {
    await runProcesslessProbe();
    return { ok: true };
  })
  .catch((error) => ({ ok: false, message: String(error) }));
