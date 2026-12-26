// Talking to the Climb is Rust (host/link), shared with the command-line tool;
// this page only shows it. host/build-web.sh builds the module.

import { demo, demoSpeed, el } from "./env.js";
import * as stage from "./stage.js";
import { day, download, kept } from "./backups.js";
import * as releases from "./releases.js";
import * as sw from "./switch.js";

const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const { number, percent } = stage;

let climb, view = "start", connected = false, wasFollowing = null;
let version = null, deviceId = null, published = null, outcome = "";
let status = null, settings = null, trainers = [];
let leaving = false, restarting = false;

// ------------------------------------------------------------------- shell

function log(text) {
  $("log").textContent += `${new Date().toLocaleTimeString()}  ${text}\n`;
  $("log").scrollTop = $("log").scrollHeight;
  $("logbox").hidden = false;
}

function go(to) {
  if (to === "control" && !connected) to = "start";
  view = to;
  document.body.dataset.view = to;
  for (const id of ["fault", "lost"]) $(id).hidden = true;
  if (to === "control") {
    stage.idle(false);
    if (status) onStatus(status);
  } else {
    saying("");
    stage.idle(to === "start");
    if (to === "done") stage.route(4, 4);
    else if (to !== "flow" && to !== "start") stage.route(4, to === "wahoo" ? 0 : 1);
    if (to !== "flow") leave();
  }
  showLink();
  showOffer();
  if (to === "start") showPending();
  scrollTo({ top: 0 });
}

function saying(text) {
  if ($("saying").textContent !== text) $("saying").textContent = text;
}

function showLink() {
  $("disconnect").hidden = !connected || view !== "control";
  for (const b of document.querySelectorAll("[role=tabpanel] button, [role=tabpanel] input")) {
    if (b.id !== "image-go") b.disabled = !connected;
  }
}

function leave() {
  if (!connected) return showLink();
  leaving = true;
  connected = false;
  climb.disconnect().catch(() => {});
  showLink();
}

function ask(title, text, yes) {
  $("ask-title").textContent = title;
  $("ask-text").textContent = text;
  $("ask-yes").textContent = yes;
  $("ask").returnValue = "no";
  $("ask").showModal();
  return new Promise((r) => $("ask").addEventListener("close", () => r($("ask").returnValue === "yes"), { once: true }));
}

/** Runs a button's action; a failure goes to the log and next to the picture. */
const act = (fn) => async () => {
  try {
    await fn();
  } catch (e) {
    log(e.message);
    if (connected) saying(`That did not work: ${e.message}.`);
  }
};

// -------------------------------------------------------------- connecting

async function open() {
  const r = await climb.open();
  version = r.version;
  deviceId = r.deviceId;
  connected = true;
  leaving = false;
  log(`connected, openclimb ${version}`);
  if (sw.calibrationPending()) await factoryCalibration();
  settings = await climb.settings();
  trainers = await climb.trainers();
  showSettings();
  showTrainers();
  showFirmware();
  checkReleases();
  showBackups();
  showLink();
}

/** Applies the calibration from this Climb's backup, made now or kept in this browser. */
async function factoryCalibration() {
  try {
    await climb.applyCalibration();
  } catch {
    const mine = (await kept()).find((b) => b.deviceId === deviceId);
    if (!mine) throw new Error("the backup of this Climb is not in this browser");
    climb.loadBackup(mine.bytes);
    await climb.applyCalibration();
  }
  sw.forgetPending();
}

const app = {
  get climb() { return climb; },
  go, log, open, demo,
  second: 1000 / demoSpeed,
  connected: () => connected,
  deviceId: () => deviceId,
  gone() { connected = false; showLink(); },
  welcome() { $("welcome").hidden = false; },
};

$("connect").onclick = async () => {
  outcome = "";
  $("connect-error").hidden = true;
  $("connect").disabled = true;
  try {
    const state = await climb.choose("any");
    if (state === "openclimb") {
      $("connect").textContent = "Connecting…";
      const fresh = sw.calibrationPending();
      await open();
      go("control");
      if (fresh) app.welcome();
    } else {
      log(`the Climb is in state ${state}`);
      deviceId = null;
      go(state);
    }
  } catch (e) {
    if (!sw.cancelled(e)) {
      log(`connecting failed: ${e.message}`);
      $("connect-error").textContent = `Could not connect: ${e.message}.`;
      $("connect-error").hidden = false;
    }
    leave();
  } finally {
    $("connect").disabled = false;
    $("connect").textContent = "Connect your Climb";
  }
};
$("disconnect").onclick = () => go("start");
for (const b of document.querySelectorAll("[data-home]")) b.onclick = () => go("start");
$("brand").onclick = (e) => { e.preventDefault(); if (!sw.running()) go("start"); };

function showPending() {
  const p = sw.pending(app);
  $("resume").hidden = !p;
  $("connect").classList.toggle("primary", !p);
  if (!p) return;
  $("resume-title").textContent = p.title;
  $("resume-text").textContent = p.text;
  $("resume-go").onclick = p.go ?? (() => $("connect").click());
}
$("resume-drop").onclick = () => { sw.forgetPending(); showPending(); };

/** Reopens the connection to the same Climb; false if it stays away. */
async function reopen(seconds) {
  const until = Date.now() + (seconds * 1000) / demoSpeed;
  while (Date.now() < until && view === "control") {
    try {
      await Promise.race([open(), sleep(until - Date.now()).then(() => { throw new Error("no answer"); })]);
      return true;
    } catch (e) {
      log(`reconnecting: ${e.message}`);
      await sleep(1000);
    }
  }
  return false;
}

async function onDisconnect() {
  const expected = leaving || restarting || view !== "control";
  connected = false;
  showLink();
  if (expected) return;
  log("connection lost");
  $("lost").hidden = false;
  $("lost-connect").hidden = true;
  $("lost-text").textContent = "Reconnecting to your Climb…";
  stage.show({ grade: status?.grade ?? 0, mode: "Offline" });
  if (await reopen(45)) {
    $("lost").hidden = true;
  } else if (view === "control") {
    $("lost-text").textContent = "The Climb does not answer. Check that it is plugged in and that you are close to it.";
    $("lost-connect").hidden = false;
  }
}
$("lost-connect").onclick = () => { go("start"); $("connect").click(); };

// -------------------------------------------------------------- the wizard

$("install-ok").onchange = () => { $("install-go").disabled = !$("install-ok").checked; };
$("install-go").onclick = () => sw.install(app, "wahoo");
$("setup-install").onclick = () => sw.install(app, "setup", true);
$("setup-return").onclick = () => sw.goBack(app, "setup", true);
$("dfu-return").onclick = () => sw.goBack(app, "dfu", true);
$("return-go").onclick = () => sw.goBack(app, "openclimb");

// -------------------------------------------------------------------- ride

const FAULTS = {
  1: ["The Climb cannot read its position", "The position sensor gives values outside its range. If this comes back after clearing, the sensor or its cable needs a look."],
  2: ["The motor stopped because the mast did not move", "Something may be blocking it, or it has reached the end of its travel. Check the mast and the bike, then clear the fault."],
  3: ["The mast could not get to the grade", "A move took too long, or the mast fell behind the road and stopped closing in. Check that nothing holds the mast back, then clear the fault."],
  4: ["The motor controller does not answer", "Unplug the Climb, wait a few seconds, and plug it in again."],
  5: ["The mast moved the wrong way", "The Climb stopped itself. Check that the bike is seated properly, then clear the fault. If it happens again, stop using the Climb and look at the log."],
};

const signed = (v) => `${v > 0 ? "+" : ""}${percent(v)}`;

function onStatus(s) {
  const trainerChanged = !status || status.trainerConnected !== s.trainerConnected;
  status = s;
  if (view !== "control") return;

  const moving = s.drive !== "off";
  const following = s.mode === 0;
  let mode, text;
  if (s.mode === 2) {
    [mode, text] = ["Finding", "Finding the end stops. Keep clear of the mast."];
  } else if (!following) {
    [mode, text] = moving && s.target !== null ? ["Moving", `Moving to ${percent(s.target)}.`] : ["Hold", "Holding. The app’s grade is ignored."];
  } else if (s.levelled) {
    [mode, text] = ["Level", "Level until you pedal again."];
  } else if (s.appGrade === null) {
    [mode, text] = ["Follow", s.appConnected ? "Ready. It tilts when your ride starts." : "Ready to follow your riding app."];
  } else {
    const extra = [];
    if (settings && (settings.intensity !== 100 || settings.descentIntensity !== 100)) {
      extra.push(settings.intensity === settings.descentIntensity
        ? `${settings.intensity} % intensity`
        : `${settings.intensity} % intensity on climbs and ${settings.descentIntensity} % on descents`);
    }
    if (s.offset) extra.push(`${signed(s.offset)} from the remote`);
    [mode, text] = ["Follow", `Following your app${extra.length ? `, with ${extra.join(" and ")}` : ""}.`];
  }
  if (s.fault) [mode, text] = ["Stopped", ""];
  saying(text);
  stage.show({
    grade: s.grade, target: s.target, cadence: s.cadence ?? 0, mode, text: number(s.grade),
    sub: following && s.appGrade !== null ? `app ${percent(s.appGrade)}` : "",
  });

  $("fault").hidden = !s.fault;
  if (s.fault) {
    const [title, why] = FAULTS[s.fault] ?? ["The motor stopped", `Fault ${s.fault}.`];
    if ($("fault-title").textContent !== title) $("fault-title").textContent = title;
    $("fault-text").textContent = why;
  }

  if (wasFollowing !== following || s.mode === 2) {
    wasFollowing = following;
    $("follow").setAttribute("aria-pressed", following);
    $("hold").setAttribute("aria-pressed", s.mode === 1);
  }
  const trainer = trainers.find((t) => t.connected);
  $("c-app").firstElementChild.classList.toggle("on", s.appConnected);
  setText("c-app-text", s.appConnected ? "Connected" : "Not connected. Choose “openclimb” as the trainer in your riding app.");
  $("c-trainer").firstElementChild.classList.toggle("on", s.trainerConnected);
  setText("c-trainer-text", s.trainerConnected
    ? `${trainer?.name || "Connected"}${s.cadence === null ? "" : `, ${s.cadence} rpm`}`
    : s.trainerPinned ? "Looking for your trainer. Turn it on or pedal to wake it." : "Looking for a trainer. Choose yours under Trainer.");
  if (trainerChanged && connected) climb.trainers().then((t) => { trainers = t; showTrainers(); }).catch(() => {});
  if ($("technical").open) showRaw(s);
}

function setText(id, text) {
  if ($(id).textContent !== text) $(id).textContent = text;
}

$("fault-clear").onclick = act(() => climb.clearFault());
$("follow").onclick = act(() => climb.follow());
$("hold").onclick = act(() => climb.hold());
$("level").onclick = act(() => climb.level());
$("grade").oninput = () => { $("go").textContent = `Go to ${percent(+$("grade").value)}`; };
$("go").onclick = act(() => climb.grade(+$("grade").value));

// Raise and lower move the Climb only while pressed.
let jogging = null;
function jogStart(button) {
  if (jogging || !connected) return;
  jogging = button;
  button.classList.add("on");
  climb.jog(+button.dataset.dir).catch((e) => log(e.message));
}
async function jogStop() {
  if (!jogging) return;
  jogging.classList.remove("on");
  jogging = null;
  for (let i = 0; i < 3; i++) {
    try { return await climb.jog(0); } catch (e) { log(`stop: ${e.message}`); }
  }
}
for (const b of document.querySelectorAll(".jog")) {
  b.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    b.setPointerCapture(e.pointerId);
    jogStart(b);
  });
  for (const ev of ["pointerup", "pointercancel", "lostpointercapture", "blur"]) b.addEventListener(ev, jogStop);
  b.addEventListener("contextmenu", (e) => e.preventDefault());
  b.addEventListener("keydown", (e) => {
    if (e.key !== " " && e.key !== "Enter") return;
    e.preventDefault();
    if (!e.repeat) jogStart(b);
  });
  b.addEventListener("keyup", jogStop);
}
addEventListener("blur", jogStop);
document.addEventListener("visibilitychange", () => { if (document.hidden) jogStop(); });

// ----------------------------------------------------------------- trainer

function showTrainers() {
  const pinned = trainers.find((t) => t.pinned);
  const isPinned = status?.trainerPinned || !!pinned;
  $("trainer-now").textContent = pinned
    ? `Your Climb connects only to ${pinned.name || pinned.address}.`
    : isPinned
      ? "Your Climb connects only to the trainer you chose, which is not in range."
      : "No trainer is chosen, so your Climb connects to the one with the strongest signal. Choose yours if there are others nearby.";
  $("forget").hidden = !isPinned;
  $("scan").classList.toggle("primary", !isPinned);
  $("trainers").replaceChildren(...trainers.map((t) => {
    const strength = t.rssi > -55 ? 4 : t.rssi > -67 ? 3 : t.rssi > -80 ? 2 : 1;
    const bars = el("span", { className: "bars", title: `${t.rssi} dBm` }, ...[1, 2, 3, 4].map((n) => el("i", { className: n <= strength ? "on" : "" })));
    bars.setAttribute("role", "img");
    bars.setAttribute("aria-label", `Signal ${strength} of 4`);
    const name = el("div", {}, el("b", { textContent: t.name || "Unnamed trainer" }), el("small", { textContent: `${t.connected ? "Connected, " : ""}${t.address}` }));
    const right = t.pinned
      ? el("em", { textContent: "Your trainer" })
      : el("button", { textContent: "Use this one", disabled: !connected, onclick: act(async () => {
          await climb.pick(t.index);
          log(`chose ${t.name || t.address}`);
          $("welcome").hidden = true;
          $("scan-text").textContent = "Saved. The Climb connects to it within a few seconds.";
          await sleep(1000);
          await refreshTrainers();
        }) });
    return el("li", {}, bars, name, right);
  }));
}
async function refreshTrainers() {
  trainers = await climb.trainers();
  showTrainers();
}
$("scan").onclick = act(async () => {
  $("scan").disabled = true;
  $("scan").textContent = "Looking for trainers…";
  try {
    trainers = await climb.scanTrainers();
    showTrainers();
    $("scan-text").textContent = trainers.length
      ? "Yours is missing? Pedal a little to wake it, close apps that are connected to it directly, and look again."
      : "No trainer found. Pedal a little to wake yours, close apps that are connected to it directly, and look again.";
  } finally {
    $("scan").disabled = !connected;
    $("scan").textContent = "Find trainers";
  }
});
$("forget").onclick = act(async () => {
  await climb.forgetTrainer();
  await sleep(500);
  status.trainerPinned = false;
  await refreshTrainers();
});
$("welcome-go").onclick = () => { $("welcome").hidden = true; selectTab("trainer"); $("scan").click(); };

// ---------------------------------------------------------------- settings

const SLIDERS = {
  "set-intensity": { key: "intensity", show: (v) => `${v} %` },
  "set-descent": { key: "descentIntensity", show: (v) => `${v} %` },
  "set-max": { key: "maxGrade", to: 100, show: (v) => percent(v) },
  "set-min": { key: "minGrade", to: -100, show: (v) => percent(-v) },
  "set-auto": { key: "autoLevelS", show: (v) => (v ? `after ${v} s` : "never") },
  "set-led": { key: "ledBrightness", show: (v) => (v ? `${v} %` : "off") },
  "set-speed": { key: "speed", show: (v) => `${v} %` },
  "set-deadband": { key: "deadband", to: 100, show: (v) => percent(v, 2) },
};
const DEFAULTS = { intensity: 100, descentIntensity: 100, speed: 100, deadband: 25, autoLevelS: 20, ledBrightness: 100, maxGrade: 2000, minGrade: -1000 };

/** Firmware before 0.7.0 has one intensity for climbs and descents, up to 150 %, and levels a rider who coasts. */
const oneIntensity = () => !!version && releases.older(version, "0.7.0");

function label(id, v) {
  document.querySelector(`output[for=${id}]`).textContent = SLIDERS[id].show(v);
  if (id === "set-intensity") {
    $("intensity-text").textContent = `A 5 % climb in the app becomes ${percent(v / 20)} on your bike.`
      + (oneIntensity() ? "" : " Zwift sends half of every climb unless you raise its trainer difficulty; 200 % makes up for that.");
  }
  if (id === "set-descent") $("descent-text").textContent = `A 2 % descent in the app becomes ${percent(v / 50)} on your bike. Zwift sends half of a descent on top of its trainer difficulty: 400 % at Zwift’s default, 200 % at full difficulty.`;
}
function showSettings() {
  $("set-descent").closest(".setting").hidden = oneIntensity();
  $("set-intensity").max = oneIntensity() ? 150 : 300;
  $("auto-text").textContent = `It tilts again when you pedal. ${oneIntensity() ? "" : "Coasting down a hill does not count as stopping. "}Set to 0 to stay tilted.`;
  for (const [id, s] of Object.entries(SLIDERS)) {
    const v = settings[s.key] / (s.to ?? 1);
    $(id).value = v;
    label(id, v);
  }
  $("set-wheelbase").value = settings.wheelbaseMm;
  $("travel").textContent = `${settings.potMin} to ${settings.potMax} on the position sensor, level at ${(settings.level / 10).toFixed(1)} mm`;
}

let wanted = {}, saveTimer = 0;
function change(part) {
  Object.assign(wanted, part);
  if (oneIntensity() && "intensity" in wanted) wanted.descentIntensity = wanted.intensity;
  $("save-state").textContent = "Saving…";
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, 400);
}
async function save() {
  const part = wanted;
  wanted = {};
  try {
    settings = await climb.saveSettings({ ...(await climb.settings()), ...part });
    $("save-state").textContent = "Saved on the Climb.";
    log(`saved ${Object.entries(part).map(([k, v]) => `${k} ${v}`).join(", ")}`);
  } catch (e) {
    $("save-state").textContent = `Not saved: ${e.message}.`;
    log(e.message);
    settings = await climb.settings().catch(() => settings);
  }
  if (!Object.keys(wanted).length) showSettings();
}
for (const [id, s] of Object.entries(SLIDERS)) {
  $(id).oninput = () => label(id, +$(id).value);
  $(id).onchange = () => change({ [s.key]: Math.round(+$(id).value * (s.to ?? 1)) });
}
$("set-wheelbase").onchange = () => {
  if ($("set-wheelbase").checkValidity() && $("set-wheelbase").value) return change({ wheelbaseMm: +$("set-wheelbase").value });
  $("save-state").textContent = "Not saved: the distance has to be between 600 and 1400 mm.";
  $("set-wheelbase").reportValidity();
};
$("defaults").onclick = async () => {
  if (await ask("Reset to defaults?", "This resets intensity, limits, motor speed, lights and fine tuning. Your trainer, wheelbase and calibration stay as they are.", "Reset")) change(DEFAULTS);
};
$("set-level").onclick = act(async () => {
  await climb.setLevelHere();
  await sleep(500);
  settings = await climb.settings();
  showSettings();
  $("save-state").textContent = "Saved. This position is now 0 %.";
  $("set-level").textContent = "Level is set";
  setTimeout(() => { $("set-level").textContent = "This is level"; }, 3000);
});
$("find-stops").onclick = act(async () => {
  if (!await ask("Find the end stops?", "The Climb moves slowly to the bottom and then to the top of its travel, which takes about 30 seconds. Get off the bike and keep clear of the mast.", "Start")) return;
  await climb.calibrate();
  $("save-state").textContent = "Finding the end stops…";
  const before = `${settings.potMin} ${settings.potMax}`;
  await sleep(2000);
  while (connected && status.mode === 2) await sleep(500);
  if (!connected) throw new Error("the connection was lost while finding the end stops");
  await sleep(500);
  settings = await climb.settings();
  showSettings();
  $("save-state").textContent = status.fault || `${settings.potMin} ${settings.potMax}` === before
    ? "The travel was not changed."
    : "Saved the new travel.";
});
$("factory-cal").onclick = act(async () => {
  await factoryCalibration();
  settings = await climb.settings();
  showSettings();
  $("save-state").textContent = "Saved. Your Climb uses its factory calibration.";
});

// ---------------------------------------------------------------- firmware

async function checkReleases() {
  published = await releases.check().catch(() => published);
  const { latest, repository, releases: list = [] } = published ?? {};
  const date = list.find((r) => r.version === latest)?.date;
  $("install-version").textContent = latest ? `This installs openclimb ${latest}${date ? `, released on ${day(date)}` : ""}.` : "";
  if (repository) {
    for (const a of document.querySelectorAll("a[data-file]")) a.href = `${repository}/blob/HEAD/${a.dataset.file}`;
    $("all-releases").href = `${repository}/releases`;
    $("other-versions").hidden = false;
  }
  if (connected && !sw.running()) showFirmware();
}

const newer = () => !!published && !!version && releases.older(version, published.latest);

function showFirmware() {
  const { latest, releases: list = [] } = published ?? {};
  $("update-title").textContent = newer() ? `openclimb ${latest} is available` : `openclimb ${version}`;
  $("update-text").textContent = outcome || (newer()
    ? `Your Climb runs ${version}. The update takes about two minutes and restarts the Climb, so do it when you are not riding. Your settings stay. If the three lights on the remote start pulsing, hold its centre button for two seconds to allow the update.`
    : !published ? "The page could not check for updates."
      : version === latest ? "Your Climb is up to date." : `The latest release is ${latest}.`);
  $("update-go").hidden = !newer();

  const shown = list.filter((r) => r.notes && !releases.older(latest, r.version)
    && (newer() ? releases.older(version, r.version) : r.version === version));
  $("news").hidden = !shown.length;
  $("news").open = newer();
  $("news-list").replaceChildren(...shown.flatMap((r) => [
    ...(shown.length > 1 ? [el("h3", { textContent: r.version })] : []),
    ...releases.notes(r.notes),
  ]));
  showOffer();
}

const DISMISSED = demo ? "openclimb-demo.dismissed-update" : "openclimb.dismissed-update";
function showOffer() {
  let dismissed = null;
  try { dismissed = localStorage.getItem(DISMISSED); } catch { /* private window */ }
  const here = view === "control" && connected && $("pane-device").hidden && !sw.running();
  $("offer").hidden = !here || !newer() || dismissed === published.latest;
  if ($("offer").hidden) return;
  $("offer-title").textContent = `openclimb ${published.latest} is available`;
  $("offer-text").textContent = `Your Climb runs ${version}.`;
}
$("offer-go").onclick = () => { selectTab("device"); $("tab-device").focus(); };
$("offer-drop").onclick = () => {
  try { localStorage.setItem(DISMISSED, published.latest); } catch { /* private window */ }
  $("offer").hidden = true;
};

/** `load` resolves to {bytes, version?}, the image and the version it should start as. */
async function update(load) {
  let expected;
  outcome = "";
  $("update-go").hidden = true;
  $("update-work").hidden = false;
  $("update-work").scrollIntoView({ block: "center", behavior: "smooth" });
  const [bar, line] = $("update-work").children;
  const others = [...document.querySelectorAll("[role=tabpanel] button, [role=tabpanel] input")];
  try {
    await sw.work(bar, line, async () => {
      for (const b of others) b.disabled = true;
      $("disconnect").hidden = true;
      sw.status("Downloading the update…");
      const image = await load();
      expected = image.version;
      await climb.update(image.bytes);
      restarting = true;
      bar.removeAttribute("value");
      line.textContent = "The Climb is restarting with the new firmware. This takes about half a minute.";
      await sleep(3000 / demoSpeed);
      connected = false;
      if (!await reopen(90)) throw new Error("the Climb did not come back after the update. Connect to it again");
    });
    if (expected && version !== expected) throw new Error(`the Climb returned to openclimb ${version} because the new firmware did not start`);
    outcome = `Done. Your Climb runs openclimb ${version}.`;
  } catch (e) {
    log(`update: ${e.message}`);
    outcome = `The update did not finish: ${e.message}.`;
  } finally {
    restarting = false;
    $("update-work").hidden = true;
    showFirmware();
    showLink();
    $("image-go").disabled = !connected || !$("image").files.length;
  }
}
$("update-go").onclick = act(() => update(() => releases.image("openclimb.bin")));
$("image").onchange = () => { $("image-go").disabled = !connected || !$("image").files.length; };
$("image-go").onclick = act(() => update(async () => ({ bytes: new Uint8Array(await $("image").files[0].arrayBuffer()) })));
$("reboot").onclick = act(async () => {
  restarting = true;
  try {
    // Firmware up to 0.6.0 restarts before it answers this write, which then only ends with the connection.
    await Promise.race([climb.reboot().catch(() => {}), sleep(3000 / demoSpeed)]);
    log("restarting");
    $("reboot").textContent = "Restarting…";
    await sleep(3000 / demoSpeed);
    connected = false;
    if (!await reopen(60)) onLostAfterRestart();
  } finally {
    restarting = false;
    $("reboot").textContent = "Restart the Climb";
    showLink();
  }
});
function onLostAfterRestart() {
  $("lost").hidden = false;
  $("lost-text").textContent = "The Climb did not come back after the restart. Check that it is plugged in.";
  $("lost-connect").hidden = false;
}

async function showBackups() {
  const list = await kept().catch(() => []);
  const mine = list.filter((b) => b.deviceId === deviceId);
  $("have-backup").textContent = mine.length
    ? `This browser has your backup from ${day(mine[0].when)}.`
    : "The backup is not in this browser, so have the file ready.";
  $("factory-cal").hidden = !mine.length;
  $("backups").replaceChildren(...(list.length ? list.map((b) => el("li", {},
    el("span", { textContent: `${b.when.toLocaleString()}${b.deviceId === deviceId ? "" : ` (another Climb, ${b.deviceId})`}` }),
    el("button", { textContent: "Download", onclick: () => download(`climb-${b.deviceId}-${b.when.toISOString().slice(0, 10)}.okbackup`, b.bytes) }),
  )) : [el("li", { textContent: "None" })]));
}

let lastReset = null;
$("technical").ontoggle = async () => {
  if (!$("technical").open || !connected) return;
  if (status) showRaw(status);
  lastReset = await climb.lastReset().catch((e) => e.message);
};
function showRaw(s) {
  const up = s.uptime;
  const rows = [
    ["Grade", percent(s.grade, 2)],
    ["Target", s.target === null ? "none" : percent(s.target, 2)],
    ["Grade from the app", s.appGrade === null ? "none" : percent(s.appGrade, 2)],
    ["Offset from the remote", signed(s.offset)],
    ["Mode", s.modeName + (s.levelled ? ", levelled" : "")],
    ["Motor", s.drive === "off" ? "off" : `${s.drive}, ${s.duty} %`],
    ["Position sensor", `${s.pot} of 4095`],
    ["Fault", s.faultName],
    ["DRV8308 fault bits", `0x${s.driverFaults.toString(16).padStart(2, "0")}`],
    ["Cadence", s.cadence === null ? "none" : `${s.cadence} rpm`],
    ["Running for", `${Math.floor(up / 3600)} h ${Math.floor(up / 60) % 60} min ${up % 60} s`],
    ["Last restart", lastReset ?? "…"],
    ["Firmware", version],
    ["Device ID", deviceId ?? "unknown"],
  ];
  const body = $("raw");
  if (body.children.length !== rows.length) body.replaceChildren(...rows.map(([k]) => el("tr", {}, el("td", { textContent: k }), el("td"))));
  rows.forEach(([, v], i) => { body.children[i].lastChild.textContent = v; });
}

$("copy-log").onclick = async () => {
  await navigator.clipboard.writeText($("log").textContent);
  $("copy-log").textContent = "Copied";
  setTimeout(() => { $("copy-log").textContent = "Copy the log"; }, 2000);
};

// -------------------------------------------------------------------- tabs

const tabs = [...document.querySelectorAll("[role=tab]")];
function selectTab(name) {
  for (const t of tabs) {
    const on = t.id === `tab-${name}`;
    t.setAttribute("aria-selected", on);
    t.tabIndex = on ? 0 : -1;
    $(t.getAttribute("aria-controls")).hidden = !on;
  }
  showOffer();
}
tabs.forEach((t, i) => {
  t.onclick = () => selectTab(t.id.slice(4));
  t.onkeydown = (e) => {
    const to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    const next = tabs[(to + tabs.length) % tabs.length];
    next.focus();
    next.click();
  };
});

// ------------------------------------------------------------------- start

go("start");
if (demo) {
  $("demo-badge").hidden = false;
  $("demo-link").replaceChildren("This page is using a simulated Climb. ", el("a", { href: "./", textContent: "Use a real one" }), ".");
  await import("./demo.js");
}
if (!navigator.bluetooth) {
  $("can-connect").hidden = true;
  $("resume").hidden = true;
  $("no-bluetooth").hidden = false;
  if (!isSecureContext) $("no-bluetooth-why").textContent = "Browsers allow Bluetooth only on https:// pages and on http://localhost. Open the page at one of those addresses.";
} else {
  $("connect").disabled = true;
  try {
    const { default: init, Climb } = await import("../pkg/openclimb_web.js");
    await init();
    climb = new Climb({
      log, onStatus, onDisconnect,
      status: (text) => { sw.status(text); log(text); },
      progress: sw.progress,
      firmware: (name) => releases.image(name).then((i) => i.bytes),
      saveBackup: (name, bytes, id) => sw.saveBackup(app, name, bytes, id),
    });
    $("connect").disabled = false;
  } catch (e) {
    log(e.message);
    $("connect-error").textContent = "The page did not load completely. Reload it.";
    $("connect-error").hidden = false;
  }
  await checkReleases();
}
