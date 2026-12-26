// A simulated Climb behind navigator.bluetooth, loaded with ?demo or
// ?demo=wahoo|setup|dfu|openclimb, for trying and testing the page without
// hardware. &speed=20 makes it faster. &remembered lists the Climb in Wahoo's
// update mode under the name of Wahoo's firmware, as a system does that
// remembers it. Protocols: docs/ble-control.md and
// docs/bootstrap.md. Its flash holds made-up data, not Wahoo's software.

import { check, older } from "./releases.js";
import { demo, demoSpeed } from "./env.js";

const params = new URLSearchParams(location.search);
const ok = (n) => `6f6b${n}-5d3c-4a8e-9b1f-2c7e4d6a8b90`;
const wahoo = (n) => `a026${n}-0a7d-4ab3-97fa-f1500f9feb8b`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms / demoSpeed));

const TABLE = Uint32Array.from({ length: 256 }, (_, n) => {
  for (let i = 0; i < 8; i++) n = n & 1 ? 0xedb88320 ^ (n >>> 1) : n >>> 1;
  return n;
});
function crc32(b) {
  let c = ~0;
  for (let i = 0; i < b.length; i++) c = TABLE[(c ^ b[i]) & 255] ^ (c >>> 8);
  return ~c >>> 0;
}
const u32 = (...v) => new Uint8Array(new Uint32Array(v).buffer);
const bytes = (...parts) => Uint8Array.from(parts.flatMap((p) => (typeof p === "number" ? [p] : [...p])));
const view = (b) => new DataView(b.buffer, b.byteOffset, b.byteLength);

const ID = [0xde, 0xc0, 0x51, 0x3e, 0x11, 0x22, 0x33, 0x44];
const flash = new Uint8Array(0x80000).fill(0xff);
for (let i = 0; i < 0x35000; i++) flash[i] = (i * 31 + (i >> 8)) & 255;
for (let i = 0x79000; i < 0x7d000; i++) flash[i] = (i * 17) & 255;
flash.set([626 & 255, 626 >> 8, 3326 & 255, 3326 >> 8], 0x77010);
flash.set([0x22, 0, 3], 0x7f000);
const uicr = new Uint8Array(0x400).fill(0xff);
const ficr = new Uint8Array(0x400).fill(0xff);
ficr.set(ID, 0x60);
function memory(addr, len) {
  if (addr >= 0x10001000) return uicr.slice(addr - 0x10001000, addr - 0x10001000 + len);
  if (addr >= 0x10000000) return ficr.slice(addr - 0x10000000, addr - 0x10000000 + len);
  return flash.slice(addr, addr + len);
}

// ---------------------------------------------------------- the GATT side

let state = demo, epoch = 0;
const NAMES = { wahoo: "KICKR CLIMB 51DE", dfu: "DFU", setup: "openclimb setup", openclimb: "openclimb" };

class Characteristic extends EventTarget {
  constructor(uuid, device, { write, read, start } = {}) {
    super();
    Object.assign(this, { uuid, device, onWrite: write, onRead: read, onStart: start, value: null, notifying: false });
  }
  async operation(fn) {
    if (!this.device.gatt.connected) throw new DOMException("GATT Server is disconnected.", "NetworkError");
    if (this.device.busy) throw new DOMException("GATT operation already in progress.", "NetworkError");
    this.device.busy = true;
    try { await sleep(12); return await fn(); } finally { this.device.busy = false; }
  }
  writeValueWithResponse(v) { const b = Uint8Array.from(v); return this.operation(() => this.onWrite?.(b)); }
  writeValueWithoutResponse(v) { return this.writeValueWithResponse(v); }
  readValue() { return this.operation(() => { this.value = view(this.onRead()); return this.value; }); }
  startNotifications() { return this.operation(() => { this.notifying = true; this.onStart?.(); return this; }); }
  notify(...parts) {
    const b = bytes(...parts), at = epoch;
    setTimeout(() => {
      if (!this.notifying || at !== epoch) return;
      this.value = view(b);
      this.dispatchEvent(new Event("characteristicvaluechanged"));
    }, 3 / demoSpeed);
  }
}

class Device extends EventTarget {
  constructor(states) {
    super();
    this.states = states;
    this.id = states.join();
    const device = this;
    this.gatt = {
      device, connected: false,
      async connect() {
        await sleep(500);
        if (!device.states.includes(state)) throw new DOMException("Bluetooth Device is no longer in range.", "NetworkError");
        this.connected = true;
        device.busy = false;
        device.services = SERVICES[state](device);
        return this;
      },
      disconnect() { drop(device); },
      async getPrimaryService(uuid) {
        const list = device.services?.[uuid];
        if (!list) throw new DOMException(`No Services matching UUID ${uuid} found in Device.`, "NotFoundError");
        return { uuid, device, getCharacteristics: async () => list, getCharacteristic: async (u) => list.find((c) => c.uuid === u) };
      },
    };
  }
  get name() {
    const now = this.states.includes(state) ? state : this.states[0];
    return NAMES[now === "dfu" && params.has("remembered") ? "wahoo" : now];
  }
}
const DEVICES = [new Device(["wahoo", "dfu"]), new Device(["setup"]), new Device(["openclimb"])];

function drop(device) {
  if (!device.gatt.connected) return;
  device.gatt.connected = false;
  epoch++;
  const e = new Event("gattserverdisconnected");
  device.dispatchEvent(e);
  device.ongattserverdisconnected?.(e);
}
async function restart(to, ms) {
  await sleep(50);
  for (const d of DEVICES) drop(d);
  state = "off";
  await sleep(ms);
  state = to;
}

Object.defineProperty(navigator, "bluetooth", {
  configurable: true,
  value: {
    async requestDevice({ filters }) {
      const service = { dfu: wahoo("ee0a"), setup: ok("0100") };
      for (let i = 0; i < 40; i++) {
        await sleep(500);
        const name = NAMES[state];
        const match = name && filters.some((f) => f.name === name || (f.namePrefix && name.startsWith(f.namePrefix)) || f.services?.includes(service[state]));
        if (match) return DEVICES.find((d) => d.states.includes(state));
      }
      throw new DOMException("User cancelled the requestDevice() chooser.", "NotFoundError");
    },
  },
});

// --------------------------------------------------------- the four states

const SERVICES = {
  off: () => ({}),

  wahoo(device) {
    const c = new Characteristic(wahoo("e002"), device, {
      write(b) {
        if (b[0] === 0x80) c.notify(1, 0x80, 1);
        if (b[0] === 0x08) restart("dfu", 800);
      },
    });
    return { [wahoo("ee01")]: [c] };
  },

  dfu(device) {
    let size = 0, got = [], phase = 0, packets = 0;
    const control = new Characteristic(wahoo("e030"), device, {
      write(b) {
        if (b[0] === 0x31) control.notify(0x31, flash.slice(0x7f000, 0x7f003));
        if (b[0] === 0x32) restart("wahoo", 1000);
        if (b[0] === 1) phase = 1;
        if (b[0] === 2 && b[1] === 1) control.notify(0x10, 2, 1);
        if (b[0] === 3) phase = 3;
        if (b[0] === 4) control.notify(0x10, 4, 1);
        if (b[0] === 5) {
          flash.fill(0xff, 0x50000, 0x77000);
          restart(size < 20000 ? "setup" : "wahoo", 1500);
        }
      },
    });
    const packet = new Characteristic(wahoo("e02f"), device, {
      write(b) {
        if (phase === 1) { size = view(b).getUint32(8, true); phase = 2; control.notify(0x10, 1, 1); }
        if (phase !== 3) return;
        got.push(...b);
        if (got.length >= size) control.notify(0x10, 3, 1);
        else if (++packets % 8 === 0) control.notify(0x11, u32(got.length));
      },
    });
    return { [wahoo("ee0a")]: [control, packet] };
  },

  setup(device) {
    let session = null;
    const layout = [0x29000, 0x2c000, 0x2c000, 0x2d000, 0x31000, 0x41000, 0x36000, 0x3c000, 0x4000, 0x79000, 0x8e];
    const control = new Characteristic(ok("0101"), device, {
      async write(b) {
        const [a, n] = b.length >= 9 ? [view(b).getUint32(1, true), view(b).getUint32(5, true)] : [];
        const done = (...p) => control.notify(0x80 | b[0], 0, ...p);
        if (b[0] === 2) {
          (async () => {
            const data = memory(a, n), at = epoch;
            for (let i = 0; i < n; i += 4096) {
              const page = data.subarray(i, i + 4096);
              if (at !== epoch) return;
              if (page.length === 4096 && page.every((x) => x === 0xff)) readout.notify(u32((a + i + 0x80000000) >>> 0), 0, 16);
              else for (let j = 0; j < page.length; j += 240) readout.notify(u32(a + i + j), page.subarray(j, j + 240));
              await sleep(40);
            }
            done(u32(a, n, crc32(data)));
          })();
        }
        if (b[0] === 3) done(u32(crc32(memory(a, n))));
        if (b[0] === 5) { session = { at: a, from: a }; done(); }
        if (b[0] === 6) done();
        if (b[0] === 7) { done(); flash.fill(0xff, 0x77000, 0x80000); settings.wheelbase = 1005; restart("openclimb", 12000); }
        if (b[0] === 8) { done(); restart("dfu", 800); }
      },
    });
    const data = new Characteristic(ok("0102"), device, { write(b) { flash.set(b, session.at); session.at += b.length; } });
    const readout = new Characteristic(ok("0103"), device);
    const info = new Characteristic(ok("0104"), device, { read: () => bytes(1, 0, 1, 2, 247, 0, 0, 1, ID, u32(...layout), u32(1, 4, 0x13, 0, 0, 0, 0)) });
    return { [ok("0100")]: [control, data, readout, info] };
  },

  openclimb(device) {
    const status = new Characteristic(ok("0002"), device, { read: () => ride.status() });
    const at = epoch;
    const timer = setInterval(() => (device.gatt.connected && at === epoch ? status.notify(ride.status()) : clearInterval(timer)), 250);
    const command = new Characteristic(ok("0003"), device, { write: (b) => ride.command(b) });
    let part = null;
    // openclimb accepts firmware changes only after its centre button was
    // held. Here that happens by itself a moment after the first request.
    let asked = 0, allowed = false;
    const control = new Characteristic(ok("0004"), device, {
      write(b) {
        const done = (...p) => control.notify(0x80 | b[0], 0, ...p);
        if ([1, 5, 6].includes(b[0]) && !allowed) {
          asked ||= Date.now();
          if (Date.now() - asked < 2500 / demoSpeed) return control.notify(0x80 | b[0], 6);
          allowed = true;
        }
        if (b[0] === 1 || b[0] === 5) { part = { update: b[0] === 1, got: [] }; done(); }
        if (b[0] === 3) {
          if (crc32(Uint8Array.from(part.got)) !== view(b).getUint32(1, true)) return control.notify(0x83, 4);
          done();
          if (part.update) { firmware = params.get("fails") ? firmware : next; restart("openclimb", 8000); }
        }
        if (b[0] === 4) done();
        if (b[0] === 6) { done(); flash.fill(0xff, 0x7f000, 0x80000); flash.fill(0, 0x77000, 0x78000); restart("dfu", 5000); }
        if (b[0] === 7) done(ID);
        if (b[0] === 8) done(u32(4), 0, u32(0, 0, 0));
      },
    });
    const data = new Characteristic(ok("0005"), device, { write: (b) => { part.got.push(...b); } });
    const list = new Characteristic(ok("0006"), device, { read: () => ride.trainers() });
    const config = new Characteristic(ok("0007"), device, { read: () => settings.encode(), write: (b) => settings.decode(b) });
    const version = new Characteristic("00002a26-0000-1000-8000-00805f9b34fb", device, { read: () => new TextEncoder().encode(firmware) });
    return { [ok("0001")]: [status, command, control, data, list, config], "0000180a-0000-1000-8000-00805f9b34fb": [version] };
  },
};

// ------------------------------------------------------------ openclimb

const next = await check().then((r) => r.latest).catch(() => "0.6.0");
let firmware = params.get("version") ?? next;

const settings = {
  bytes: [100, 100, 25, 20, 100], max: 2000, min: -1000, wheelbase: 1005, level: 3400, low: 600, high: 3300, up: 100, down: 100,
  // Firmware before 0.7.0 knows the first 18 bytes only.
  short: () => older(firmware, "0.7.0"),
  encode() {
    const all = bytes(2, this.bytes, new Uint8Array(new Int16Array([this.max, this.min, this.wheelbase, this.level, this.low, this.high, this.up, this.down]).buffer));
    return this.short() ? all.slice(0, 18) : all;
  },
  decode(b) {
    const v = view(b), w = (i) => v.getInt16(6 + 2 * i, true);
    if (b[1] < 10 || b[1] > 150 || b[2] < 20 || b[3] < 5 || w(0) < 0 || w(0) > 2000 || w(1) > 0 || w(1) < -1500 || w(2) < 600 || w(2) > 1400) return;
    this.bytes = [...b.slice(1, 6)];
    [this.max, this.min, this.wheelbase, this.level, this.low, this.high] = [0, 1, 2, 3, 4, 5].map(w);
    [this.up, this.down] = b.length >= 22 && !this.short() ? [w(6), w(7)] : [b[1], b[1]];
  },
};

const ROAD = [2, 4, 6.5, 8, 7, 9.5, 12, 6, 3, -2, -5, -7, -3, 0];
const TRAINERS = [
  { addr: [1, 0x22, 0x33, 0x44, 0x55, 0xc6], rssi: -48, name: "Turbo 200" },
  { addr: [9, 0x21, 0x7c, 0x10, 0x55, 0xe4], rssi: -71, name: "Neighbour trainer" },
];
const ride = {
  mode: 0, grade: 0, target: null, jog: 0, fault: params.has("fault") ? Number(params.get("fault")) : 0,
  offset: 0, trainer: 0, pinned: params.has("fresh") ? null : 0, sweep: 0,
  born: performance.now(),
  app() { return params.has("fresh") ? null : ROAD[Math.floor((performance.now() - this.born) / 6000) % ROAD.length]; },
  tick(dt) {
    if (this.fault) return;
    const clamp = (g) => Math.max(settings.min / 100, Math.min(settings.max / 100, g));
    if (this.mode === 0) this.target = this.app() === null ? null : clamp((this.app() * (this.app() < 0 ? settings.down : settings.up)) / 100 + this.offset);
    if (this.mode === 2) {
      this.sweep += dt * demoSpeed;
      this.target = this.sweep < 5 ? -10.5 : 20.5;
      if (this.sweep > 14) { this.mode = 1; this.target = 0; settings.low = 622; settings.high = 3331; }
    }
    if (this.jog) { this.grade = Math.max(-10.5, Math.min(20.5, this.grade + this.jog * 4 * dt)); return; }
    if (this.target === null) return;
    const d = this.target - this.grade;
    this.moving = Math.abs(d) > 0.03 ? Math.sign(d) : 0;
    this.grade += Math.sign(d) * Math.min(Math.abs(d), 7 * dt);
  },
  status() {
    const b = new Uint8Array(24), v = view(b);
    const app = this.app(), dir = this.jog || (this.fault ? 0 : this.moving) || 0;
    b[0] = 2;
    b[1] = (this.trainer === null ? 0 : 1) | (this.pinned === null ? 0 : 2);
    v.setUint16(2, 1567 + this.grade * 92, true);
    v.setInt16(4, Math.round(this.grade * 100), true);
    v.setInt16(6, this.target === null || this.jog ? 0x7fff : Math.round(this.target * 100), true);
    b[8] = dir > 0 ? 1 : dir < 0 ? 2 : 0;
    b[9] = dir ? 60 : 0;
    b[10] = this.fault;
    v.setUint32(12, (performance.now() - this.born) / 1000, true);
    b[16] = this.mode;
    b[17] = app === null ? 0 : 2;
    v.setInt16(18, this.offset * 100, true);
    v.setInt16(20, app === null ? 0x7fff : app * 100, true);
    v.setUint16(22, app === null ? 0xffff : 84 + Math.round(Math.sin(performance.now() / 3000) * 3), true);
    return b;
  },
  command(b) {
    commands.push([...b]);
    const hold = (g) => { this.mode = 1; this.jog = 0; this.target = g; };
    if (b[0] === 1) hold(view(b).getInt16(1, true) / 100);
    if (b[0] === 2) hold(null);
    if (b[0] === 3) this.fault = 0;
    if (b[0] === 4) { hold(null); this.moving = 0; this.jog = [0, 1, -1][b[1]]; }
    if (b[0] === 5) { if (b[1]) { hold(null); this.moving = 0; } else this.mode = 0; }
    if (b[0] === 6) hold(0);
    if (b[0] === 0x10) restart("openclimb", 2000);
    if (b[0] === 0x21) this.pinned = null;
    if (b[0] === 0x23) this.pinned = this.trainer = TRAINERS.findIndex((t) => t.addr.every((x, i) => x === b[2 + i]));
    if (b[0] === 0x30) { settings.level += Math.round(this.grade * 100); this.grade = 0; }
    if (b[0] === 0x31) { this.mode = 2; this.sweep = 0; }
  },
  trainers() {
    const addr = (i) => (i === null ? Array(7).fill(0xff) : [1, ...TRAINERS[i].addr]);
    return bytes(1, addr(this.trainer), addr(this.pinned), TRAINERS.length,
      ...TRAINERS.map((t) => bytes(1, t.addr, t.rssi & 255, t.name.length, new TextEncoder().encode(t.name))));
  },
};
setInterval(() => ride.tick(0.05), 50);

// For tests from the browser console.
const commands = [];
globalThis.simulatedClimb = { commands, ride, settings, restart, get state() { return state; } };
