// The guided steps between Wahoo's firmware and openclimb. The work itself is
// Rust (host/link), shared with the command-line tool.

import { el, journey } from "./env.js";
import { day, download, keep, kept } from "./backups.js";
import * as stage from "./stage.js";

const $ = (id) => document.getElementById(id);

export const cancelled = (e) => /cancel|chooser/i.test(e.message);

let flow = null, bar = null, line = null, busy = false, wake = null;

export const running = () => busy;
export function status(text) { if (line) line.textContent = text; }
export function progress(done, total) {
  if (!bar) return;
  bar.max = total || 1;
  bar.value = done;
  stage.along(done / (total || 1));
}

/** Shows progress in these elements and keeps the device awake while fn runs. */
export async function work(barElement, lineElement, fn) {
  busy = true;
  [bar, line] = [barElement, lineElement];
  bar.removeAttribute("value");
  try { wake = await navigator.wakeLock?.request("screen"); } catch { /* not allowed on low battery */ }
  try {
    return await fn();
  } finally {
    busy = false;
    bar = line = null;
    wake?.release().catch(() => {});
    wake = null;
  }
}
addEventListener("beforeunload", (e) => { if (busy) e.preventDefault(); });

/**
 * A step: title, body (nodes, made when it starts), label for its button, and
 * run. `choose` first asks the browser for a Climb in that state, `check` has
 * to be ticked, `wait` seconds have to pass, `fail` says where a failure
 * leaves the Climb, `auto` starts it without a click.
 */
function start(app, f) {
  flow = { ...f, at: 0 };
  $("flow-title").textContent = f.title;
  $("flow-lead").textContent = f.lead;
  app.go("flow");
  render(app);
}

function render(app) {
  const f = flow;
  stage.route(f.steps.length, f.at);
  $("flow-steps").replaceChildren(...f.steps.map((s, i) => {
    const li = el("li", { className: i < f.at ? "done" : i === f.at ? "now" : "todo" }, el("h2", { textContent: s.title }));
    if (i === f.at) {
      li.setAttribute("aria-current", "step");
      li.append(current(app, s));
    }
    return li;
  }));
  const step = f.steps[f.at];
  $("flow-foot").replaceChildren(...(step.cancel
    ? [el("button", { className: "quiet", textContent: "Stop and put Wahoo’s firmware back", onclick: () => !busy && cancel(app, true) })]
    : step.leave
      ? [el("button", { className: "quiet", textContent: "Not now", onclick: () => !busy && app.go(step.leave) })]
      : []));
}

function current(app, s) {
  const f = flow;
  const button = el("button", { className: "primary", textContent: s.label });
  const error = el("p", { className: "error", hidden: true });
  error.setAttribute("role", "alert");
  const help = el("p", { hidden: true });
  const again = el("button", { className: "quiet", textContent: "Find out what my Climb is running", hidden: true, onclick: () => app.go("start") });
  const progressBar = el("progress", { max: 1 });
  progressBar.setAttribute("aria-label", s.title);
  const progressLine = el("p", { className: "note" });
  progressLine.setAttribute("role", "status");
  const working = el("div", { className: "work", hidden: true }, progressBar, progressLine);
  const check = s.check && el("input", { type: "checkbox" });
  const label = check && el("label", { className: "check" }, check, s.check);
  let ready = true;
  const refresh = () => { button.disabled = busy || !ready || (check && !check.checked) || (s.blocked?.() ?? false); };
  s.refresh = refresh;
  if (check) check.onchange = refresh;

  if (s.wait) {
    ready = false;
    let left = s.wait;
    const tick = () => {
      if (flow !== f || f.steps[f.at] !== s) return;
      ready = left <= 0;
      button.textContent = ready ? s.label : `The Climb is restarting (${left} s)`;
      refresh();
      if (left-- > 0) setTimeout(tick, app.second);
    };
    tick();
  }

  const run = async () => {
    error.hidden = help.hidden = again.hidden = true;
    button.hidden = true;
    if (label) label.hidden = true;
    working.hidden = false;
    $("flow-foot").hidden = true;
    try {
      await work(progressBar, progressLine, async () => {
        if (s.choose && !s.chosen) {
          status(`Choose ${LISTED[s.choose]} in the list…`);
          await app.climb.choose(s.choose);
          s.chosen = true;
        }
        await s.run();
      });
      if (flow !== f || f.over) return;
      f.at++;
      render(app);
      $("flow-steps").children[f.at]?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    } catch (e) {
      s.chosen = false;
      button.hidden = false;
      working.hidden = true;
      if (label) label.hidden = false;
      error.hidden = false;
      if (cancelled(e)) {
        error.textContent = "No Climb was chosen.";
        help.textContent = s.missing ?? "If it is not in the list yet, wait half a minute and try again.";
      } else {
        app.log(`${s.title}: ${e.message}`);
        error.textContent = `That did not work: ${e.message}.`;
        help.textContent = s.fail;
        again.hidden = false;
        button.textContent = "Try again";
      }
      help.hidden = !help.textContent;
    } finally {
      $("flow-foot").hidden = false;
      refresh();
    }
  };
  button.onclick = run;
  refresh();
  if (s.auto) queueMicrotask(run);
  return el("div", { className: "body" }, ...(s.body?.() ?? []), ...(label ? [label] : []), error, help, button, working, again);
}

const p = (text) => el("p", { textContent: text });
// Wahoo's update mode uses the address of Wahoo's firmware, so a computer or
// phone that remembers the Climb lists it under the firmware's name.
const LISTED = { setup: "“openclimb setup”", dfu: "“DFU” or “KICKR CLIMB”", openclimb: "“openclimb”" };
const IN_UPDATE_MODE = "Your Climb is in Wahoo’s update mode. The list shows it as “DFU”, or still as “KICKR CLIMB” if this computer or phone remembers it from before.";
function finish(app, view) {
  flow.over = true;
  journey.clear();
  app.go(view);
}

// ------------------------------------------------------------ installing

let saved = null;

/** Called by the Rust side with a new backup. */
export async function saveBackup(app, name, bytes, deviceId) {
  saved = { name: app.demo ? `simulated-${name}` : name, bytes, deviceId, kept: true };
  try {
    await keep(deviceId, bytes);
  } catch (e) {
    saved.kept = false;
    app.log(`could not keep a copy in this browser: ${e?.message ?? e}`);
  }
  if (!app.demo) download(saved.name, bytes);
  app.log(`backup saved as ${saved.name}`);
}

/** `from`: "wahoo", or "setup" on a Climb that already runs openclimb setup; `chosen` if the user just chose it. */
export function install(app, from, chosen = false) {
  const { climb } = app;
  const steps = [];
  if (from === "wahoo") {
    steps.push({
      title: "Start openclimb setup", auto: true, label: "Start", leave: "start",
      body: () => [p("The page downloads Wahoo’s firmware 1.0.4 from Wahoo, to keep in your backup for the way back. Then your Climb restarts in update mode and receives a small setup program.")],
      run: async () => {
        await climb.installStart();
        journey.set({ flow: "install", step: "backup" });
      },
      fail: "Nothing is installed yet. Wait a minute while the Climb restarts by itself, then try again.",
    });
  }
  steps.push({
    title: "Back up your Climb", label: chosen ? "Back up" : "Choose “openclimb setup”", choose: "setup", chosen, cancel: true,
    body: () => [p(`${chosen ? "" : "Your Climb now shows up under a new name. "}The page copies its memory to a file, together with Wahoo’s firmware 1.0.4, so you can go back to Wahoo’s firmware later.`)],
    run: () => climb.installBackup(),
    fail: "Your Climb is unchanged and still runs openclimb setup. Try again.",
  }, {
    title: "Install openclimb", label: "Install openclimb", cancel: true,
    check: "I have the backup file, and the Climb stays plugged in",
    body: () => [
      el("p", {}, "The backup was downloaded as ", el("b", { textContent: saved.name }), ". Move it somewhere safe. ",
        saved.kept ? "This browser keeps a copy too, until you clear its data." : "This browser could not keep a copy, so the file is the only one."),
      el("button", { textContent: "Download the backup again", onclick: () => download(saved.name, saved.bytes) }),
      p("Do not unplug the Climb during this step. It switches over at the end, and losing power in that second would leave it unable to start."),
    ],
    run: async () => {
      await climb.installSwitch();
      journey.set({ flow: "install", step: "calibrate" });
    },
    fail: "Leave the Climb plugged in. If it still runs openclimb setup, you can try again.",
  }, {
    title: "Connect to openclimb", label: "Choose “openclimb”", choose: "openclimb", wait: 25,
    body: () => [p("Your Climb restarts with openclimb. Connect to it once more to give it its factory calibration.")],
    missing: "If “openclimb” does not appear within a minute, open this page again and choose “openclimb setup” to repeat the last step.",
    run: async () => {
      await app.open();
      finish(app, "control");
      app.welcome();
    },
    fail: "openclimb is on your Climb. Only the calibration is missing. Try again.",
  });
  start(app, { title: "Installing openclimb", lead: "Leave the Climb plugged in and this page open.", steps });
}

// ----------------------------------------------- back to Wahoo's firmware

const sendStock = (app) => ({
  title: "Send Wahoo’s firmware", label: "Choose your Climb", choose: "dfu",
  body: () => [p(IN_UPDATE_MODE)],
  missing: "The Climb stays in this mode for about a minute. If it is gone from the list, open this page again and choose “openclimb setup”.",
  run: async () => {
    await app.climb.sendStock();
    finish(app, "done");
  },
  fail: "Wait a minute. The Climb goes back to openclimb setup by itself, and you can connect again.",
});

export function cancel(app, chosen = false) {
  journey.set({ flow: "cancel" });
  start(app, {
    title: "Putting Wahoo’s firmware back", lead: "openclimb is not installed yet, so only Wahoo’s application has to be sent again.",
    steps: [{
      title: "Put Wahoo’s firmware back", label: chosen ? "Put it back" : "Choose “openclimb setup”", choose: "setup", chosen, leave: "start",
      body: () => [p("The page sends Wahoo’s firmware 1.0.4 to your Climb. If it does not have the file yet, it downloads it from Wahoo.")],
      run: async () => {
        if (await app.climb.cancel()) return finish(app, "done");
        flow.steps.push(sendStock(app));
      },
      fail: "Wait a minute. The Climb goes back to openclimb setup by itself, and you can try again.",
    }],
  });
}

function backupStep(app, deviceId, leave) {
  let loaded = null;
  const step = {
    title: "Choose your backup", label: "Use this backup", leave,
    blocked: () => !loaded,
    body: () => {
      const info = el("p");
      const use = (bytes, source) => {
        try {
          const b = app.climb.loadBackup(bytes);
          if (deviceId && b.deviceId !== deviceId) throw new Error("this backup is from another Climb");
          loaded = b;
          info.textContent = `Backup from ${day(b.created)}, ${source}. It is complete${deviceId ? " and belongs to this Climb" : ""}.${b.hasStock ? "" : " It does not hold Wahoo’s firmware 1.0.4, so the page downloads that from Wahoo."}`;
          info.className = "";
        } catch (e) {
          loaded = null;
          info.textContent = `This file cannot be used: ${e.message}.`;
          info.className = "error";
        }
        step.refresh?.();
      };
      const file = el("input", { type: "file", accept: ".okbackup" });
      file.setAttribute("aria-label", "Backup file");
      file.onchange = async () => file.files[0] && use(new Uint8Array(await file.files[0].arrayBuffer()), "from the file");
      const other = el("div", { className: "stack" }, p("Choose the backup file made when you installed openclimb. Its name starts with “climb-” and ends with “.okbackup”."), file);
      const stored = el("div", { className: "cluster" });
      kept().then((list) => {
        const mine = list.filter((b) => !deviceId || b.deviceId === deviceId);
        if (!mine.length) return;
        if (mine.length > 1) {
          const select = el("select", { onchange: () => use(mine[select.value].bytes, "kept in this browser") },
            ...mine.map((b, i) => el("option", { value: i, textContent: b.when.toLocaleString() })));
          select.setAttribute("aria-label", "Backups kept in this browser");
          stored.append(select);
        }
        use(mine[0].bytes, "kept in this browser");
        const more = el("details", {}, el("summary", { textContent: "Use a file instead" }));
        other.replaceWith(more);
        more.append(other);
      }).catch((e) => app.log(`could not read the backups kept in this browser: ${e?.message ?? e}`));

      const stock = el("div", { className: "stack", hidden: true });
      const stockFile = el("input", { type: "file", accept: ".bin" });
      stockFile.setAttribute("aria-label", "Wahoo’s firmware file");
      stockFile.onchange = async () => {
        try {
          await app.climb.loadStock(new Uint8Array(await stockFile.files[0].arrayBuffer()));
          stock.replaceChildren(p("That is Wahoo’s firmware 1.0.4. You can continue."));
        } catch (e) { stock.firstChild.textContent = `This file cannot be used: ${e.message}.`; }
        step.refresh();
      };
      stock.append(p("If you have Wahoo’s file Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin, choose it here."), stockFile);
      step.askStock = () => { stock.hidden = false; };
      return [info, stored, other, stock];
    },
    run: async () => {
      try {
        await app.climb.prepareReturn();
      } catch (e) {
        step.askStock();
        throw e;
      }
    },
    fail: "Your Climb is unchanged. This backup does not hold Wahoo’s firmware, so the page needs it from Wahoo’s server before it starts. Check your internet connection.",
  };
  return step;
}

/** `from`: what the Climb runs now, "openclimb", "dfu" or "setup". */
export function goBack(app, from, chosen = false) {
  const { climb } = app;
  const steps = [backupStep(app, app.deviceId(), from === "openclimb" ? "control" : "start")];
  if (from === "openclimb") {
    steps.push({
      title: "Remove openclimb", label: "Remove openclimb", leave: "control",
      check: "The Climb is plugged in and stays plugged in",
      body: () => [
        p("The page sends Wahoo’s start-up software from your backup, then the Climb restarts in Wahoo’s update mode. Your openclimb settings are erased."),
        p("When the three lights on the remote start pulsing, hold its centre button for two seconds. The Climb only accepts this once you have."),
        p("Do not unplug the Climb. It switches over at the end, and losing power in those five seconds would leave it unable to start. Repairing that means opening it and using a debug probe."),
      ],
      run: async () => {
        if (!app.connected()) await app.open();
        await climb.returnStage();
        app.gone();
        journey.set({ flow: "return", step: "dfu" });
      },
      fail: "Leave the Climb plugged in and try again.",
    });
  }
  if (from !== "setup") {
    steps.push({
      title: "Start openclimb setup", label: chosen && from === "dfu" ? "Start" : "Choose your Climb", choose: "dfu", chosen: chosen && from === "dfu",
      body: () => [p(`${IN_UPDATE_MODE} It receives the small setup program.`)],
      run: async () => {
        await climb.returnBootstrap();
        journey.set({ flow: "return", step: "setup" });
      },
      fail: "The Climb is still in Wahoo’s update mode. Try again.",
    });
  }
  steps.push({
    title: "Put Wahoo’s firmware back", label: chosen && from === "setup" ? "Put it back" : "Choose “openclimb setup”", choose: "setup", chosen: chosen && from === "setup",
    body: () => [p("The page restores your Climb’s own settings, then sends Wahoo’s firmware 1.0.4.")],
    run: async () => {
      if (await climb.returnFinish()) return finish(app, "done");
      flow.steps.push(sendStock(app));
    },
    fail: "Wait a minute. The Climb goes back to openclimb setup by itself, and you can try again.",
  });
  start(app, { title: "Going back to Wahoo’s firmware", lead: "Leave the Climb plugged in and this page open.", steps });
}

/** A switch that was under way when the page closed: {title, text, go}, or null. */
export function pending(app) {
  const j = journey.get();
  if (j?.flow === "install" && j.step === "backup") {
    return { title: "You were installing openclimb", text: "Your Climb runs openclimb setup. The next step is the backup.", go: () => install(app, "setup") };
  }
  if (j?.flow === "install") {
    return { title: "openclimb is almost ready", text: "Connect to “openclimb” once more to finish. It still needs its factory calibration.", go: null };
  }
  if (j?.flow === "cancel") {
    return { title: "You were putting Wahoo’s firmware back", text: "Your Climb still runs openclimb setup.", go: () => cancel(app) };
  }
  if (j?.flow === "return") {
    return { title: "You were going back to Wahoo’s firmware", text: "Your Climb cannot be used until this is finished. Keep it plugged in and have your backup ready.", go: () => goBack(app, j.step) };
  }
  return null;
}

export const forgetPending = () => journey.clear();
export const calibrationPending = () => journey.get()?.flow === "install" && journey.get().step === "calibrate";
