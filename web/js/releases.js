// The published firmware. Browsers may not read GitHub's release files from a
// page, so tools/build-site.sh puts the latest release next to the page.

import { el } from "./env.js";

const get = async (path) => {
  const r = await fetch(`firmware/${path}`, { cache: "no-store" });
  if (!r.ok) throw new Error(`could not download ${path} (${r.status})`);
  return r;
};

/** {latest, images, repository?, releases?: [{version, date, notes, url}]} */
export const check = async () => (await get("releases.json")).json();

/** An image of the latest release: {version, bytes}. */
export async function image(name) {
  const { latest, images } = await check();
  const { path, sha256 } = images[name];
  const bytes = new Uint8Array(await (await get(path)).arrayBuffer());
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  if ([...digest].map((b) => b.toString(16).padStart(2, "0")).join("") !== sha256) {
    throw new Error("the download is damaged");
  }
  return { version: latest, bytes };
}

export function older(a, b) {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  const i = x.findIndex((n, j) => n !== y[j]);
  return i >= 0 && x[i] < y[i];
}

/** Release notes as elements: paragraphs and lists, other Markdown as plain text. */
export function notes(text) {
  const out = [];
  for (const line of text.split(/\r?\n/)) {
    const plain = line.trim().replace(/^#+\s*/, "").replace(/\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/\*\*|`/g, "");
    const item = plain.match(/^[-*]\s+(.*)/);
    if (item) {
      if (out.at(-1)?.tagName !== "UL") out.push(el("ul", { className: "bullets" }));
      out.at(-1).append(el("li", { textContent: item[1] }));
    } else if (plain && /^\s{2,}/.test(line) && out.at(-1)?.tagName === "UL") {
      out.at(-1).lastChild.append(` ${plain}`);
    } else if (plain) {
      out.push(el("p", { textContent: plain }));
    }
  }
  return out;
}
