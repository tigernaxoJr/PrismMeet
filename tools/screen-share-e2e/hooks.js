// Injected before the app loads: keep handles to every RTCPeerConnection and the room ticket.
(() => {
  window.__pcs = [];
  const Orig = window.RTCPeerConnection;
  window.RTCPeerConnection = function (...a) { const pc = new Orig(...a); window.__pcs.push(pc); return pc; };
  window.RTCPeerConnection.prototype = Orig.prototype;
  Object.setPrototypeOf(window.RTCPeerConnection, Orig);
  const tryHook = () => {
    const ti = window.__TAURI_INTERNALS__;
    if (!ti || ti.__hooked) return !!ti;
    const inv = ti.invoke.bind(ti);
    ti.invoke = async (cmd, args, opts) => {
      const r = await inv(cmd, args, opts);
      if (cmd === "create_room") window.__session = r;
      return r;
    };
    ti.__hooked = true;
    return true;
  };
  if (!tryHook()) { const t = setInterval(() => tryHook() && clearInterval(t), 1); }
})();
