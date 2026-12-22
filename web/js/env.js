const params = new URLSearchParams(location.search);

/** The simulated Climb's starting state, or null on a real one. */
export const demo = params.has("demo") ? params.get("demo") || "openclimb" : null;
export const demoSpeed = Number(params.get("speed")) || 1;

export function el(tag, props = {}, ...children) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
}

// What was under way when the page was closed, so it can be resumed.
const KEY = demo ? "openclimb-demo.journey" : "openclimb.journey";
export const journey = {
  get() {
    try { return JSON.parse(localStorage.getItem(KEY)); } catch { return null; }
  },
  set(j) {
    try { localStorage.setItem(KEY, JSON.stringify(j)); } catch { /* private window: no resuming */ }
  },
  clear() {
    try { localStorage.removeItem(KEY); } catch { /* as above */ }
  },
};
