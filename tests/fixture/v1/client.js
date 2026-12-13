// A pinned consumer. Run the same assertions against both family builds.
(() => {
  function rejects(call, expected) {
    try { call(); }
    catch (error) {
      if (error instanceof expected) return;
      throw error;
    }
    throw Error("Unexpectedly accepted an invalid client call");
  }

  for (const major of [0, 2, "1", null]) {
    rejects(() => Orbit.mountClient(major, () => {}), RangeError);
  }
  rejects(() => Orbit.mountClient(1, null), TypeError);

  Orbit.mountClient(1, api => {
    "use strict";
    const first = api.snapshot();
    const current = first.workspaces[first.index];
    for (const value of [Orbit, api, first, first.tools, first.workspaces, ...first.workspaces]) {
      if (!Object.isFrozen(value)) throw Error("Mutable public contract");
    }
    rejects(() => { current.name = "Edited"; }, TypeError);
    rejects(() => api.open("constructor"), RangeError);
    rejects(() => api.switch("missing"), RangeError);
    rejects(() => api.switch(-1), RangeError);
    rejects(() => api.subscribe(null), TypeError);
    rejects(() => Orbit.mountClient(1, () => {}), Error);
    if (JSON.stringify(first) !== JSON.stringify(api.snapshot())) throw Error("Rejected call mutated state");
    window.contract = {api, first};
  });
})();
