// One bounded verification at a time; invalidation always wins over a reply.
export function sessionLiveness({ getSession, verify, suspend, enable, fail, timeoutMs = 5000 }) {
  let epoch = 0, pending = null, pendingEpoch = -1, controller = null;
  function invalidate() {
    epoch++;
    suspend();
    controller?.abort();
  }
  function check() {
    const current = getSession();
    if (!current) return Promise.resolve(false);
    if (pending) return pendingEpoch === epoch ? pending : pending.then(() => check());
    suspend();
    const version = epoch;
    pendingEpoch = version;
    controller = new AbortController();
    const signal = controller.signal;
    let timer;
    const timeout = new Promise((_, reject) => {
      timer = setTimeout(() => { controller?.abort(); reject(new Error("timeout")); }, timeoutMs);
    });
    const interrupted = new Promise((_, reject) => {
      signal.addEventListener("abort", () => reject(new Error("cancelled")), { once: true });
    });
    pending = (async () => {
      try {
        const valid = await Promise.race([Promise.resolve().then(() => verify(current, signal)), timeout, interrupted]);
        if (version !== epoch || current !== getSession()) return false;
        if (!valid) throw new Error("session changed");
        enable();
        return true;
      } catch {
        if (version === epoch && current === getSession()) fail();
        return false;
      } finally {
        clearTimeout(timer);
        controller = null;
        pending = null;
      }
    })();
    return pending;
  }
  return { check, invalidate };
}
