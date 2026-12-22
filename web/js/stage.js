// The pictures: the bike on the Climb, and the route of a guided switch.

const $ = (id) => document.getElementById(id);
const AXLE = [300, 300];
const SCALE = 0.572;
const WHEELBASE = 360;
const still = matchMedia("(prefers-reduced-motion: reduce)");

let shown = 0, wanted = 0, spinning = false, crank = 0, frame = 0, last = 0;

export function number(v, digits = 1) {
  const text = Math.abs(v).toFixed(digits);
  return `${v < 0 && Number(text) !== 0 ? "−" : ""}${text}`;
}
export const percent = (v, digits) => `${number(v, digits)} %`;

function draw() {
  const rise = WHEELBASE * shown / 100;
  $("bike").setAttribute("transform", `translate(${AXLE}) rotate(${(-Math.asin(shown / 100) * 180) / Math.PI}) scale(${SCALE})`);
  $("carriage").setAttribute("transform", `translate(0 ${AXLE[1] - rise})`);
  for (const id of ["cranks", "cranks-near", "ring"]) $(id).setAttribute("transform", `rotate(${crank} 538 742)`);
  // 50 teeth, so a turn of the ring moves the chain by 50 links of 2 units.
  $("chain").style.strokeDashoffset = (-crank * 100) / 360;
}

function step(now) {
  const dt = Math.min(now - last, 100);
  last = now;
  shown += (wanted - shown) * (still.matches ? 1 : 1 - Math.exp(-dt / 140));
  if (spinning && !still.matches) crank = (crank + spinning * 0.006 * dt) % 360;
  const settled = Math.abs(wanted - shown) < 0.01;
  if (settled) shown = wanted;
  draw();
  frame = settled && !(spinning && !still.matches) ? 0 : requestAnimationFrame(step);
}

/** `text` is the number on the stone, or null for none. */
export function show({ grade, target = null, cadence = 0, mode, text = null, sub = "" }) {
  wanted = Math.max(-15, Math.min(25, grade));
  spinning = cadence;
  $("b-mode").textContent = mode;
  $("b-grade").textContent = text ?? "–";
  $("b-unit").textContent = text === null ? "" : "%";
  $("b-sub").textContent = sub;
  const aim = $("aim");
  aim.style.display = target === null ? "none" : "";
  if (target !== null) aim.setAttribute("transform", `translate(0 ${AXLE[1] - WHEELBASE * target / 100})`);
  if (!frame) {
    last = performance.now();
    frame = requestAnimationFrame(step);
  }
}

// While nothing is connected the bike rides over a made-up col.
const COL = [3, 6, 8, 5, 9, 11, 7, 0, -6, -4, 0];
let timer = 0;
export function idle(on) {
  clearInterval(timer);
  timer = 0;
  if (!on) return;
  let i = 0;
  const next = () => {
    const g = COL[i++ % COL.length];
    show({ grade: g, cadence: g < 0 ? 0 : 80, mode: "Col", text: number(g, 0), sub: "example" });
  };
  next();
  if (!still.matches) timer = setInterval(next, 2600);
}

// Each step of a switch is a stretch of road that ends at its milestone.
let posts = 0, at = 0, behind = 0, latest = 0;
function ride(share) {
  const road = $("route-ridden");
  const length = road.getTotalLength();
  road.style.strokeDasharray = length;
  road.style.strokeDashoffset = length * (1 - Math.min(1, share));
}
export function route(count, current) {
  [posts, at, behind, latest] = [count, current, 0, 0];
  const road = $("route-ridden");
  const length = road.getTotalLength();
  $("route-posts").replaceChildren(...Array.from({ length: count }, (_, i) => {
    const { x, y } = road.getPointAtLength((length * (i + 1)) / count);
    const g = document.createElementNS("http://www.w3.org/2000/svg", "g");
    g.setAttribute("class", `post ${i < current ? "done" : i === current ? "now" : ""}`);
    g.setAttribute("transform", `translate(${x - (i === count - 1 ? 30 : 0)} ${y - 12})`);
    g.innerHTML = `<path class="stone" d="M-25 0 V-38 A25 25 0 0 1 25 -38 V0 Z"/><text class="stone-text" y="-18" font-size="32">${i < current ? "✓" : i + 1}</text>`;
    return g;
  }));
  ride(current / count);
}
/** Progress within the current step, which may have several transfers. */
export function along(share) {
  if (!posts) return;
  if (share < latest) behind += (1 - behind) * 0.6 * latest;
  latest = share;
  ride((at + behind + (1 - behind) * 0.6 * share) / posts);
}
