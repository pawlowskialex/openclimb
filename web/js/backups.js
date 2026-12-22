// A copy of each backup in this browser, in case the downloaded file goes
// missing. A key is the Climb's device ID and the time.

import { demo } from "./env.js";

function open() {
  return new Promise((resolve, reject) => {
    const r = indexedDB.open(demo ? "openclimb-demo" : "openclimb", 1);
    r.onupgradeneeded = () => r.result.createObjectStore("backups");
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
}

export async function keep(deviceId, bytes) {
  const db = await open();
  const key = `${deviceId} ${new Date().toISOString().slice(0, 16).replace("T", " ")}`;
  await new Promise((resolve, reject) => {
    const t = db.transaction("backups", "readwrite");
    t.objectStore("backups").put(bytes, key);
    t.oncomplete = resolve;
    t.onerror = () => reject(t.error);
  });
  navigator.storage?.persist?.().catch(() => {});
}

/** Newest first: [{deviceId, when, bytes}]. */
export async function kept() {
  const db = await open();
  const list = await new Promise((resolve, reject) => {
    const out = [];
    const r = db.transaction("backups").objectStore("backups").openCursor();
    r.onsuccess = () => {
      const c = r.result;
      if (!c) return resolve(out);
      const [deviceId, ...when] = String(c.key).split(" ");
      out.push({ deviceId, when: new Date(`${when.join("T")}Z`), bytes: c.value });
      c.continue();
    };
    r.onerror = () => reject(r.error);
  });
  return list.sort((a, b) => b.when - a.when);
}

export const day = (d) => new Date(d).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });

export function download(name, bytes) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([bytes], { type: "application/octet-stream" }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
}
