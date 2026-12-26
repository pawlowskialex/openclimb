"""Motor tuning experiments against the openclimb firmware's tuning aids.

uv run --with bleak --with sounddevice --with numpy python -I tools/climb_lab.py <experiment> [args]

The Climb has to run a firmware built with the tuning aids, which released
images do not have: in fw/, cargo run --release -p openclimb --features lab

Each experiment records the firmware's 100 Hz trace to experiments/<name>.csv
and prints a summary. Run without arguments for the list.

lowspeed, creep, load and follow take label=<name> and are meant to be run twice, with
nobody on the bike (label=empty) and with the rider sitting on it without
pedalling (label=rider); `report empty rider` then compares the two without a
Climb. They keep the mast between -3 % and +8 %, stop at the first fault and
leave it latched. Experiments that
measure sound record from the input device named "External Microphone" (a
microphone fixed to the Climb) and keep the clips in experiments/audio/.
"""
import asyncio
import csv
import pathlib
import struct
import sys
import time

from bleak import BleakClient, BleakScanner

BASE = "-5d3c-4a8e-9b1f-2c7e4d6a8b90"
STATUS, COMMAND = (f"6f6b000{i}{BASE}" for i in (2, 3))
FTMS_CONTROL_POINT = "00002ad9-0000-1000-8000-00805f9b34fb"
FIRMWARE_REV = "00002a26-0000-1000-8000-00805f9b34fb"
PARAMS = ["stop_mode", "idle_off_ms", "reverse_pause_ms", "fault_clear_ms", "jog_duty", "trace", "duty_min",
          "duty_per_count", "deadband", "restart", "ramp_up", "ramp_down", "duty_scale", "stall_window_ms",
          "start_delay_ms", "adc_oversample", "poll_reg", "poll_count", "spi_speed", "invert_direction", "boost_step",
          "jog_duty_fine", "creep_kp", "creep_ki", "creep_max_duty", "creep_start_duty", "follow_kp", "follow_ki"]
DEFAULTS = dict(zip(PARAMS, [0, 3000, 200, 20, 60, 0, 12, 25, 3, 8, 20, 50, 100, 500, 0, 4, 0x2A, 1, 0, 0, 30,
                             0, 50, 200, 20, 60, 100, 200]))
# The speed output's resolution in a firmware built with the tuning aids.
PWM_TOP = 656
# The firmware's register values, and Wahoo's, which the variants below start from.
DEFAULT_REGS = [0x9051, 0x0010, 0x03FF, 0x8800, 0x0043, 0x3007, 0x04B0, 0x03B6, 0x012C, 0x0258, 0xF064, 0x05DC]
STOCK_REGS = [0x9151, 0x0010, 0x03FF, 0x0800, 0x0043, 0x3007, 0x04B0, 0x03B6, 0x012C, 0x0258, 0xF064, 0x05DC]
UP, DOWN = 1, 2
OUT = pathlib.Path(__file__).resolve().parent.parent / "experiments"
RATE = 48000
BANDS = [(20, 200), (200, 1000), (1000, 4000), (4000, 10000), (10000, 20000)]


class Audio:
    """Continuous recording from the microphone on the Climb."""

    def __init__(self):
        import numpy as np
        import sounddevice as sd
        self.np = np
        device = next(i for i, d in enumerate(sd.query_devices())
                      if d["max_input_channels"] > 0 and "External Microphone" in d["name"])
        self.blocks = []
        self.count = 0
        self.stream = sd.InputStream(samplerate=RATE, channels=1, device=device, dtype="float32", callback=self._block)
        self.stream.start()

    def _block(self, data, frames, when, status) -> None:
        self.blocks.append(data[:, 0].copy())
        self.count += frames

    def mark(self) -> int:
        return self.count

    def clip(self, start: int, end: int):
        x = self.np.concatenate(self.blocks) if self.blocks else self.np.zeros(0, dtype="float32")
        return x[start:end]

    def save(self, name: str, x) -> None:
        import wave
        (OUT / "audio").mkdir(parents=True, exist_ok=True)
        with wave.open(str(OUT / "audio" / f"{name}.wav"), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(RATE)
            w.writeframes((self.np.clip(x, -1, 1) * 32767).astype("<i2").tobytes())

    def measure(self, x) -> dict:
        """Level, A-weighted level and band levels in dB relative to full scale, and the strongest tones."""
        np = self.np
        if len(x) < RATE // 10:
            return dict(level=-120.0, a=-120.0, bands=[-120.0] * len(BANDS), tones=[])
        x = x - np.mean(x)
        spectrum = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
        f = np.fft.rfftfreq(len(x), 1 / RATE)
        power = spectrum * 2.0 / (np.sum(np.hanning(len(x)) ** 2) * len(x))
        f2 = f ** 2
        aw = (12194 ** 2 * f2 ** 2) / ((f2 + 20.6 ** 2) * np.sqrt((f2 + 107.7 ** 2) * (f2 + 737.9 ** 2)) * (f2 + 12194 ** 2) + 1e-30)
        aw = (aw * 10 ** (2.0 / 20)) ** 2
        db = lambda v: 10 * np.log10(v + 1e-20)
        audible = f >= 20
        bands = [float(db(np.sum(power[(f >= lo) & (f < hi)]))) for lo, hi in BANDS]
        smooth = np.convolve(power, np.ones(9) / 9, mode="same")
        tones = []
        work = (smooth * aw).copy()
        work[~audible] = 0
        for _ in range(3):
            i = int(np.argmax(work))
            tones.append((float(f[i]), float(db(smooth[i] * 9))))
            lo, hi = np.searchsorted(f, f[i] * 0.94), np.searchsorted(f, f[i] * 1.06)
            work[lo:hi + 1] = 0
        return dict(level=float(db(np.sum(power[audible]))), a=float(db(np.sum((power * aw)[audible]))), bands=bands, tones=tones)


class Sample:
    __slots__ = ("t", "pot", "duty", "drive", "enabled", "braking", "fault", "drv", "spread", "reg", "ones", "odd", "level")

    def __init__(self, t, pot, duty, flags, reg, spread, counts, polling):
        self.t, self.pot, self.duty, self.spread = t, pot, duty / 2, spread
        # Without a register to report, the firmware sends the PWM compare value: the exact drive level.
        self.level = duty / 2 if polling else reg * 100 / PWM_TOP
        self.reg, self.drv, self.ones, self.odd = reg, reg & 0xFF, counts & 15, counts >> 4
        self.drive, self.enabled, self.braking, self.fault = flags & 3, bool(flags & 4), bool(flags & 8), bool(flags & 16)


class Lab:
    def __init__(self, client: BleakClient):
        self.c = client
        self.samples: list[Sample] = []
        self.status = None
        self.replies: asyncio.Queue = asyncio.Queue()
        self.captures: asyncio.Queue = asyncio.Queue()
        self._last_tick = None
        self._wraps = 0
        self.polling = False
        self.fine_jog = False

    @classmethod
    async def open(cls) -> "Lab":
        dev = await BleakScanner.find_device_by_name("openclimb", timeout=20)
        if dev is None:
            sys.exit("openclimb not found")
        c = BleakClient(dev)
        await c.connect()
        lab = cls(c)
        lab.version = (await c.read_gatt_char(FIRMWARE_REV)).decode()
        await c.start_notify(STATUS, lab._on_notify)
        try:
            await lab.rreg(0)
        except asyncio.TimeoutError:
            await c.disconnect()
            sys.exit(f"openclimb {lab.version} on this Climb was built without the tuning aids; "
                     "flash one built with --features lab")
        for name, value in DEFAULTS.items():
            await lab.set(name, value)
        return lab

    def _on_notify(self, _, d: bytearray) -> None:
        d = bytes(d)
        if d[0] == 0xA0:
            for i in range(1, len(d) - 9, 10):
                tick, pot, duty, flags, reg, spread, counts = struct.unpack("<HHBBHBB", d[i:i + 10])
                if self._last_tick is not None and tick < self._last_tick - 30000:
                    self._wraps += 1
                self._last_tick = tick
                self.samples.append(Sample((tick + 65536 * self._wraps) * 0.01, pot, duty, flags, reg, spread, counts, self.polling))
        elif d[0] == 0xA1:
            self.replies.put_nowait((d[1], struct.unpack("<H", d[2:4])[0]))
        elif d[0] == 0xA2:
            micros, others, last_other = struct.unpack("<IBH", d[2:9])
            bits = [(d[9 + i // 8] >> (i % 8)) & 1 for i in range((len(d) - 9) * 8)]
            self.captures.put_nowait(dict(reg=d[1], seconds=micros / 1e6, others=others, last_other=last_other, bits=bits))
        else:
            self.status = d

    async def cmd(self, data: bytes) -> None:
        await self.c.write_gatt_char(COMMAND, data, response=True)

    async def set(self, name: str, value: int) -> None:
        await self.cmd(bytes([0x40, PARAMS.index(name)]) + struct.pack("<H", value))

    async def wreg(self, reg: int, value: int) -> None:
        await self.cmd(bytes([0x41, reg]) + struct.pack("<H", value))

    async def rreg(self, reg: int) -> int:
        while not self.replies.empty():
            self.replies.get_nowait()
        await self.cmd(bytes([0x42, reg]))
        r, v = await asyncio.wait_for(self.replies.get(), 3)
        assert r == reg
        return v

    async def grade(self, percent: float) -> None:
        await self.cmd(b"\x01" + struct.pack("<h", round(percent * 100)))

    async def jog(self, direction: int) -> None:
        await self.cmd(bytes([0x04, direction]))

    async def stop(self) -> None:
        await self.cmd(b"\x02")

    async def clear_fault(self) -> None:
        await self.cmd(b"\x03")

    async def level(self, percent: float) -> None:
        """The drive level of jogs, in steps of 0.01 %."""
        if not self.fine_jog:
            await self.set("jog_duty", 0)
            self.fine_jog = True
        await self.set("jog_duty_fine", round(percent * 100))

    async def creep(self, counts_per_second: float, seconds: float) -> None:
        """Follow a reference moving at this rate (negative: down); the firmware ends it after 9 s or 500 counts at most."""
        await self.cmd(b"\x45" + struct.pack("<hB", round(counts_per_second * 10), round(seconds * 10)))

    async def trace(self, on: bool, faults: bool = False) -> None:
        self.polling = faults
        await self.set("trace", (1 if on else 0) | (2 if faults else 0))
        if on:
            await asyncio.sleep(0.3)
            self.samples.clear()

    def status_fields(self) -> dict:
        d = self.status
        _, flags, pot, grade, target, drive, duty, fault, drv, up = struct.unpack("<BBHhhBBBBI", d[:16])
        return dict(pot=pot, grade=grade / 100, drive=drive, duty=duty, fault=fault, drv=drv)

    async def settle(self, timeout: float = 12) -> None:
        """Waits until the motor has been off for half a second."""
        end = time.monotonic() + timeout
        quiet = 0
        while time.monotonic() < end:
            await asyncio.sleep(0.1)
            quiet = quiet + 1 if self.status and self.status[8] == 0 else 0
            if quiet >= 5:
                return

    async def close(self) -> None:
        try:
            await self.stop()
            await self.set("trace", 0)
            for name, value in DEFAULTS.items():
                await self.set(name, value)
            for reg, value in enumerate(DEFAULT_REGS):
                await self.wreg(reg, value)
        finally:
            await self.c.disconnect()


def save(name: str, samples: list[Sample]) -> None:
    OUT.mkdir(exist_ok=True)
    with open(OUT / f"{name}.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["t", "pot", "duty", "drive", "enabled", "braking", "fault", "reg_value", "spread", "reads_ones", "reads_odd", "level"])
        for s in samples:
            w.writerow([f"{s.t:.2f}", s.pot, s.duty, s.drive, int(s.enabled), int(s.braking), int(s.fault), f"{s.reg:04x}", s.spread,
                        s.ones, s.odd, f"{s.level:.2f}"])


def gaps(samples: list[Sample]) -> int:
    return sum(1 for a, b in zip(samples, samples[1:]) if round((b.t - a.t) * 100) != 1)


def segments(samples: list[Sample]) -> list[list[Sample]]:
    """Runs of consecutive samples with the motor driving."""
    out, cur = [], []
    for s in samples:
        if s.drive:
            cur.append(s)
        elif cur:
            out.append(cur)
            cur = []
    if cur:
        out.append(cur)
    return out


def onset(samples: list[Sample], start: int, counts: int = 12) -> float | None:
    """Seconds from samples[start] until the pot has left its starting value for good."""
    base = sum(s.pot for s in samples[max(0, start - 5):start + 1]) / len(samples[max(0, start - 5):start + 1])
    for i in range(start, len(samples) - 3):
        if all(abs(s.pot - base) >= counts for s in samples[i:i + 3]):
            return samples[i].t - samples[start].t
    return None


def speed(seg: list[Sample]) -> float:
    """Counts per second over the middle half of a driving segment."""
    mid = seg[len(seg) // 4: 3 * len(seg) // 4]
    if len(mid) < 5:
        return 0.0
    return (mid[-1].pot - mid[0].pot) / (mid[-1].t - mid[0].t)


def ripple(seg: list[Sample]) -> float:
    """RMS deviation of the speed (over 50 ms) from its mean over the middle half, counts per second."""
    mid = seg[len(seg) // 4: 3 * len(seg) // 4]
    v = [(b.pot - a.pot) * 20 for a, b in zip(mid, mid[5:])]
    if len(v) < 5:
        return 0.0
    m = sum(v) / len(v)
    return (sum((x - m) ** 2 for x in v) / len(v)) ** 0.5


def mean(xs) -> float:
    xs = list(xs)
    return sum(xs) / len(xs) if xs else 0.0


async def exp_idle(lab: Lab, args) -> None:
    """Registers, and pot noise with the motor off."""
    regs = [await lab.rreg(r) for r in range(12)]
    print("registers:", " ".join(f"{v:04x}" for v in regs), " faults:", f"{await lab.rreg(0x2A):04x}")
    await lab.trace(True, faults=True)
    await asyncio.sleep(2)
    s = lab.samples[:]
    save("idle", s)
    pots = [x.pot for x in s]
    print(f"{len(s)} samples, {gaps(s)} gaps, pot {min(pots)}..{max(pots)} mean {mean(pots):.1f},"
          f" spread within a tick: mean {mean(x.spread for x in s):.1f} max {max(x.spread for x in s)}")


async def jog_for(lab: Lab, direction: int, seconds: float) -> None:
    await lab.jog(direction)
    await asyncio.sleep(seconds)
    await lab.stop()


def describe(samples: list[Sample]) -> None:
    """One line per stretch of driving in a trace."""
    print(f"{len(samples)} samples, {gaps(samples)} gaps")
    prev_end = None
    start = None
    for i, x in enumerate(samples + [None]):
        driving = x is not None and x.drive
        if driving and start is None:
            start = i
        if not driving and start is not None:
            seg = samples[start:i]
            d = onset(samples[:i], start)
            since = "first " if prev_end is None else f"{seg[0].t - prev_end:5.2f}s"
            rest = samples[i:i + 80]
            coast = (rest[-1].pot - seg[-1].pot) if rest else 0
            print(f"  t={seg[0].t:7.2f} after {since} {'up  ' if seg[0].drive == UP else 'down'} for {len(seg) / 100:4.2f}s"
                  f"  motion after {'  none' if d is None else f'{d * 1000:4.0f}ms'}  pot {seg[0].pot:4d}->{seg[-1].pot:4d}"
                  f"  then {coast:+4d}  speed {speed(seg):+6.0f}/s  ripple {ripple(seg):4.0f}  duty {max(q.duty for q in seg):5.1f}"
                  f"  spread {mean(q.spread for q in seg):4.1f}  faults {sorted({q.drv for q in seg})}"
                  f"{'  FAULT' if any(q.fault for q in seg) else ''}")
            prev_end = seg[-1].t
            start = None


async def exp_seq(lab: Lab, args) -> None:
    """A scripted sequence: u<s>/d<s> jog, w<s> wait, g<percent> grade, stop, clear, name=value, r<reg>=<hex>, as=<name>."""
    name = "seq"
    await lab.trace(True, faults=True)
    for a in args:
        if a.startswith("as="):
            name = a[3:]
        elif a[0] == "r" and "=" in a and a[1:a.index("=")].isdigit():
            await lab.wreg(int(a[1:a.index("=")]), int(a.split("=")[1], 16))
        elif "=" in a:
            k, v = a.split("=")
            await lab.set(k, int(v))
        elif a == "stop":
            await lab.stop()
        elif a == "clear":
            await lab.clear_fault()
        elif a[0] in "ud":
            await jog_for(lab, UP if a[0] == "u" else DOWN, float(a[1:]))
        elif a[0] == "w":
            await asyncio.sleep(float(a[1:]))
        elif a[0] == "g":
            await lab.grade(float(a[1:]))
    await asyncio.sleep(0.4)
    s = lab.samples[:]
    save(name, s)
    describe(s)
    print("end:", lab.status_fields())


def stdev(xs) -> float:
    xs = list(xs)
    m = mean(xs)
    return (sum((x - m) ** 2 for x in xs) / max(len(xs), 1)) ** 0.5


async def exp_noise(lab: Lab, args) -> None:
    """Pot noise at rest for each ADC oversampling setting."""
    print("oversample  ticks/s  pot mean  stdev  min..max  spread in tick")
    for n in range(0, 7):
        await lab.set("adc_oversample", n)
        await lab.trace(True)
        t0 = time.monotonic()
        await asyncio.sleep(3)
        s = lab.samples[:]
        rate = len(s) / (s[-1].t - s[0].t)
        wall = len(s) / (time.monotonic() - t0)
        pots = [x.pot for x in s]
        print(f"  {2 ** n:4d}x     {wall:6.1f}   {mean(pots):7.1f}  {stdev(pots):5.2f}  {min(pots)}..{max(pots)}  {mean(x.spread for x in s):5.1f}")
        save(f"noise-{2 ** n}x", s)


VARIANTS = {
    "stock": {},
    "basic": {3: 0x8800},
    "loose-lock": {3: 0x6800},
    "loose-lock-adv0": {3: 0x6800, 1: 0x0000},
    "loose-lock-adv40": {3: 0x6800, 1: 0x0028},
    "loose-lock-adv80": {3: 0x6800, 1: 0x0050},
    "gate-20mA-240ns": {4: 0x0051},
    "gate-10mA-15us-240ns": {4: 0x00D0},
    "gate-130mA": {4: 0x0047},
    "pwm-25k": {0: 0x9111},
    "pwm-100k": {0: 0x9191},
    "async-rect": {0: 0x9051},
    "async-basic": {0: 0x9051, 3: 0x8800},
}


async def apply_variant(lab: Lab, name: str) -> None:
    """Wahoo's values with the variant's changes on top."""
    for reg, value in enumerate(STOCK_REGS):
        await lab.wreg(reg, value)
    await lab.set("duty_scale", 100)
    for key, value in VARIANTS[name].items():
        if isinstance(key, str):
            await lab.set(key, value)
        else:
            await lab.wreg(key, value)


async def restore_defaults(lab: Lab) -> None:
    """Back to the firmware's own values."""
    for reg, value in enumerate(DEFAULT_REGS):
        await lab.wreg(reg, value)
    await lab.set("duty_scale", DEFAULTS["duty_scale"])


async def exp_sound(lab: Lab, args) -> None:
    """Sound level and spectrum of steady jogs for DRV8308 register variants (all, or the ones named; duties=30,60,100 takes=1 steady=1.0)."""
    duties = [30, 60, 100]
    takes, steady = 1, 1.0
    names = []
    for a in args:
        if a.startswith("duties="):
            duties = [int(x) for x in a[7:].split(",")]
        elif a.startswith("takes="):
            takes = int(a[6:])
        elif a.startswith("steady="):
            steady = float(a[7:])
        else:
            names.append(a)
    audio = Audio()
    await lab.set("adc_oversample", 4)
    await lab.set("fault_clear_ms", 20)
    await lab.grade(0)
    await asyncio.sleep(1.5)
    await lab.settle()
    await asyncio.sleep(0.5)
    floor = audio.measure(audio.clip(audio.mark() - RATE // 2, audio.mark()))
    print(f"microphone floor {floor['level']:.1f} dB, A-weighted {floor['a']:.1f} dB (relative to full scale)")
    print("variant              duty dir  speed  level   A-wtd   20-200 200-1k  1k-4k 4k-10k 10k-20k  strongest tones (Hz)")
    for take, name in ((t, n) for t in range(1, takes + 1) for n in (names or VARIANTS)):
        await apply_variant(lab, name)
        for duty in duties:
            await lab.set("jog_duty", duty)
            for direction in (UP, DOWN):
                await lab.trace(True)
                await lab.jog(direction)
                await asyncio.sleep(0.85)
                a = audio.mark()
                await asyncio.sleep(steady)
                b = audio.mark()
                await lab.stop()
                await asyncio.sleep(1.0)
                seg = (segments(lab.samples[:]) or [[]])[0]
                x = audio.clip(a, b)
                tag = f"{name}-{duty}-{'up' if direction == UP else 'down'}" + (f".{take}" if takes > 1 else "")
                audio.save(tag, audio.clip(a - int(0.85 * RATE), b + RATE // 2))
                m = audio.measure(x)
                v = (seg[-1].pot - seg[-60].pot) / 0.59 if len(seg) > 80 else 0
                tones = " ".join(f"{f:5.0f}" for f, _ in m["tones"])
                print(f"  {name:18s} {duty:3d} {'up  ' if direction == UP else 'down'} {v:+5.0f}  {m['level']:6.1f}  {m['a']:6.1f}   "
                      + " ".join(f"{q:6.1f}" for q in m["bands"]) + f"   {tones}"
                      + ("  FAULT" if lab.status_fields()["fault"] else ""))
        await restore_defaults(lab)
        if lab.status_fields()["fault"]:
            await lab.clear_fault()
        await lab.grade(0)
        await lab.settle()


async def exp_regs(lab: Lab, args) -> None:
    """Speed, smoothness and ADC noise for DRV8308 register variants (all, or the ones named)."""
    await lab.set("adc_oversample", 4)
    await lab.set("fault_clear_ms", 20)
    await lab.grade(0)
    await asyncio.sleep(1)
    await lab.settle()
    print("variant                 duty   speed up/down     ripple up/down  spread  faults at stop")
    for name in (args or VARIANTS):
        await apply_variant(lab, name)
        for duty in (30, 60, 100):
            await lab.set("jog_duty", duty)
            await lab.trace(True)
            faults = []
            for direction in (UP, DOWN):
                await jog_for(lab, direction, 1.3)
                await asyncio.sleep(1.2)
                faults.append(lab.status_fields()["drv"])
            s = lab.samples[:]
            save(f"regs-{name}-{duty}", s)
            segs = segments(s)
            if len(segs) != 2:
                print(f"  {name:22s} {duty:3d}   {len(segs)} driving stretches instead of 2")
                continue
            up, down = segs
            print(f"  {name:22s} {duty:3d}   {speed(up):+6.0f} {speed(down):+6.0f}    {ripple(up):6.1f} {ripple(down):6.1f}"
                  f"   {mean(q.spread for q in up + down):5.1f}   {faults}{'  FAULT' if any(q.fault for q in s) else ''}")
        await restore_defaults(lab)
        if lab.status_fields()["fault"]:
            await lab.clear_fault()
        await lab.grade(0)
        await lab.settle()


async def exp_freeze(lab: Lab, args) -> None:
    """Freezes the CPU during a slow upward jog and reports how far the mast went before the watchdog reset."""
    duty = int(args[0]) if args else 15
    await lab.set("adc_oversample", 4)
    await lab.set("jog_duty", duty)
    await lab.trace(True)
    await lab.jog(UP)
    await asyncio.sleep(1.5)
    try:
        await asyncio.wait_for(lab.c.write_gatt_char(COMMAND, bytes([0x43, 0xDE, 0xAD]), response=True), 1.0)
    except Exception:
        pass
    await asyncio.sleep(0.3)
    s = lab.samples[:]
    save("freeze", s)
    moving = [x for x in s if x.drive]
    last = s[-1]
    rate = speed(moving)
    print(f"before the freeze: {len(moving) / 100:.2f} s of jog at {duty} %, {rate:+.0f} counts/s, last traced pot {last.pot} at t={last.t:.2f}")
    try:
        await lab.c.disconnect()
    except Exception:
        pass
    await asyncio.sleep(11)
    new = await Lab.open()
    lab.c, lab.version = new.c, new.version
    await asyncio.sleep(0.6)
    f = new.status_fields()
    up = struct.unpack("<I", new.status[12:16])[0]
    travelled = f["pot"] - last.pot
    print(f"after the reset: firmware {new.version}, uptime {up} s, pot {f['pot']}, drive {f['drive']}")
    print(f"mast moved {travelled:+d} counts after the last traced sample; an unprotected 8 s at this speed would be {rate * 8:+.0f}")


MOVE_CONFIGS = {
    "defaults": {},
    "brake": {"stop_mode": 2},
    "ramp-1s": {"ramp_up": 10},
    "ramp-0.25s": {"ramp_up": 40},
    "ramp-1s-soft-stop": {"ramp_up": 10, "ramp_down": 20, "duty_per_count": 15},
    "top-60": {"duty_scale": 60},
    "before-tuning": {"adc_oversample": 0, "deadband": 6, "restart": 15, "fault_clear_ms": 0},
}


async def exp_moves(lab: Lab, args) -> None:
    """Time, landing error and sound of positioning moves for control settings (all, or the ones named)."""
    audio = Audio()
    np = audio.np
    to_pot = await grade_to_pot(lab)
    print("config               move   time   error  loudest 50 ms  mean while moving  sound energy   (A-weighted dB)")
    for name in (args or MOVE_CONFIGS):
        for k, v in {**DEFAULTS, **MOVE_CONFIGS[name]}.items():
            if k != "trace":
                await lab.set(k, v)
        await lab.grade(0)
        await asyncio.sleep(0.5)
        await lab.settle()
        totals = dict(time=0.0, error=0.0, energy=0.0, peak=-200.0)
        for g in (5, 0, 1, 0, -3, 0):
            await lab.trace(True)
            a = audio.mark()
            await lab.grade(g)
            await wait_stopped(lab, quiet=0.6)
            b = audio.mark()
            part = lab.samples[:]
            driving = [i for i, x in enumerate(part) if x.drive]
            duration = (driving[-1] - driving[0] + 1) / 100 if driving else 0.0
            error = mean(x.pot for x in part[-30:]) - to_pot(g)
            x = audio.clip(a, b)
            audio.save(f"move-{name}-{g:+d}", x)
            win = RATE // 20
            levels = [audio.measure(x[i:i + RATE // 10])["a"] for i in range(0, max(1, len(x) - RATE // 10), win)]
            loud = [v for v in levels if v > -60]
            energy = 10 * np.log10(sum(10 ** (v / 10) for v in levels) * 0.05 + 1e-12)
            peak = max(levels)
            avg = 10 * np.log10(np.mean([10 ** (v / 10) for v in loud])) if loud else -99
            print(f"  {name:18s} {g:+3d}%  {duration:5.2f}  {error:+6.1f}   {peak:7.1f}        {avg:7.1f}          {energy:7.1f}"
                  + ("  FAULT" if lab.status_fields()["fault"] else ""))
            totals["time"] += duration
            totals["error"] += abs(error)
            totals["energy"] += 10 ** (energy / 10)
            totals["peak"] = max(totals["peak"], peak)
        print(f"  {name:18s} all   {totals['time']:5.2f}  {totals['error'] / 6:6.1f}   {totals['peak']:7.1f}"
              f"                         {10 * np.log10(totals['energy']):7.1f}")


READ_SETS = {
    "default": {},
    "stock": {0: 0x9151, 3: 0x0800},
    "async": {0: 0x9051, 3: 0x0800},
    "soft-decel": {"ramp_down": 20, "duty_per_count": 12},
}


async def exp_reads(lab: Lab, args) -> None:
    """Reliability of DRV8308 register reads during moves: reads [set ...] reg=<hex> count=<n> speed=<0-3>; sets are DRV8308 register sets on top of the firmware's."""
    reg, count, speed, names = 0x2A, 8, 0, []
    for a in args:
        if a.startswith("reg="):
            reg = int(a[4:], 16)
        elif a.startswith("count="):
            count = int(a[6:])
        elif a.startswith("speed="):
            speed = int(a[6:])
        else:
            names.append(a)
    await lab.set("poll_reg", reg)
    await lab.set("poll_count", count)
    await lab.set("spi_speed", speed)
    print(f"register {reg:#04x}, {count} reads per tick, SPI {125 << speed} kHz")
    print("set                 reads   0xFFFF        other    by phase: rising / steady / falling duty     0xFFFF reads per tick    values seen (last read of a tick)")
    for name in (names or ["default"]):
        for key, value in READ_SETS[name].items():
            if isinstance(key, str):
                await lab.set(key, value)
            else:
                await lab.wreg(key, value)
        before = await lab.rreg(reg)
        await lab.grade(0)
        await asyncio.sleep(0.6)
        await lab.settle()
        await lab.trace(True, faults=True)
        for g in (6, 0, -4, 0, 2, 0, 5, 0, -5, 0):
            await lab.grade(g)
            await wait_stopped(lab, quiet=0.5, timeout=9)
        s = [x for x in lab.samples[:] if x.drive]
        save(f"reads-{name}-{reg:02x}-{count}-{speed}", lab.samples[:])
        after = await lab.rreg(reg)
        total = len(s) * count
        ones = sum(x.ones for x in s)
        odd = sum(x.odd for x in s)
        phases = {"rising": [0, 0], "steady": [0, 0], "falling": [0, 0]}
        prev = None
        for x in s:
            phase = "steady" if prev is None or x.duty == prev else ("rising" if x.duty > prev else "falling")
            prev = x.duty
            phases[phase][0] += x.ones
            phases[phase][1] += count
        hist = {}
        for x in s:
            hist[x.ones] = hist.get(x.ones, 0) + 1
        values = {}
        for x in s:
            values[x.reg] = values.get(x.reg, 0) + 1
        ph = " / ".join(f"{100 * a / max(b, 1):4.1f} %" for a, b in phases.values())
        seen = " ".join(f"{v:04x}:{n}" for v, n in sorted(values.items(), key=lambda kv: -kv[1])[:6])
        print(f"  {name:17s} {total:6d}  {ones:5d} {100 * ones / max(total, 1):4.1f} %  {odd:5d}    {ph}   driven {len(s) / 100:5.2f} s    "
              + " ".join(f"{k}:{hist[k]}" for k in sorted(hist)) + f"    {seen}   idle before/after {before:04x}/{after:04x}"
              + ("  FAULT" if lab.status_fields()["fault"] else ""))
        await restore_defaults(lab)
        if lab.status_fields()["fault"]:
            await lab.clear_fault()


def runs(bits: list[int]) -> list[tuple[int, int]]:
    """(start, length) of each run of ones."""
    out, start = [], None
    for i, b in enumerate(bits + [0]):
        if b and start is None:
            start = i
        elif not b and start is not None:
            out.append((start, i - start))
            start = None
    return out


async def exp_capture(lab: Lab, args) -> None:
    """Timing of the DRV8308's unanswered reads during steady jogs: capture [set ...] duties=30,60,100 reg=<hex> speed=<0-3>."""
    duties, reg, speed, names = [30, 60, 100], 0x2A, 0, []
    for a in args:
        if a.startswith("duties="):
            duties = [int(x) for x in a[7:].split(",")]
        elif a.startswith("reg="):
            reg = int(a[4:], 16)
        elif a.startswith("speed="):
            speed = int(a[6:])
        else:
            names.append(a)
    await lab.set("spi_speed", speed)
    print(f"register {reg:#04x}, SPI {125 << speed} kHz")
    print("set               duty dir  mast speed  read every  unanswered   bursts  burst length ms (median, max)  burst spacing ms (median)  pot counts per spacing  other values")
    for name in (names or ["default"]):
        for key, value in READ_SETS[name].items():
            if isinstance(key, str):
                await lab.set(key, value)
            else:
                await lab.wreg(key, value)
        await lab.grade(0)
        await asyncio.sleep(0.6)
        await lab.settle()
        for duty in duties:
            await lab.set("jog_duty", duty)
            for direction in (UP, DOWN):
                while not lab.captures.empty():
                    lab.captures.get_nowait()
                await lab.trace(True)
                await lab.jog(direction)
                await asyncio.sleep(0.9)
                await lab.cmd(bytes([0x44, reg]))
                try:
                    c = await asyncio.wait_for(lab.captures.get(), 3)
                except asyncio.TimeoutError:
                    c = None
                await lab.stop()
                await asyncio.sleep(0.9)
                seg = (segments(lab.samples[:]) or [[]])[0]
                v = abs(seg[-1].pot - seg[-40].pot) / 0.39 if len(seg) > 60 else 0.0
                tag = f"{name:17s} {duty:3d} {'up  ' if direction == UP else 'down'}  {v:6.0f}/s"
                if c is None:
                    print(f"  {tag}   no capture received")
                    continue
                dt = c["seconds"] / len(c["bits"]) * 1000
                r = runs(c["bits"])
                lengths = sorted(n * dt for _, n in r)
                gaps_ms = sorted((b[0] - a[0]) * dt for a, b in zip(r, r[1:]))
                med = lambda xs: xs[len(xs) // 2] if xs else 0.0
                OUT.mkdir(exist_ok=True)
                with open(OUT / f"capture-{name}-{reg:02x}-{duty}-{'up' if direction == UP else 'down'}.txt", "w") as f:
                    f.write(f"# {dt:.4f} ms per read, mast speed {v:.0f} counts/s\n" + "".join(str(b) for b in c["bits"]) + "\n")
                print(f"  {tag}    {dt * 1000:5.0f} us    {100 * sum(c['bits']) / len(c['bits']):5.1f} %    {len(r):4d}      {med(lengths):5.2f} {max(lengths, default=0):5.2f}"
                      f"                {med(gaps_ms):7.2f}                  {med(gaps_ms) * v / 1000:6.2f}             "
                      + (f"{c['others']} (last {c['last_other']:04x})" if c["others"] else "none"))
        await restore_defaults(lab)
        if lab.status_fields()["fault"]:
            await lab.clear_fault()
        await lab.grade(0)
        await lab.settle()


async def exp_wrongway(lab: Lab, args) -> None:
    """Makes the driver turn against the command and checks that the firmware stops the move: wrongway [duty] [grade]."""
    duty = int(args[0]) if args else 20
    grade = float(args[1]) if len(args) > 1 else None
    await lab.set("jog_duty", duty)
    await lab.trace(True)
    start = lab.status_fields()["pot"]
    await lab.set("invert_direction", 1)
    try:
        if grade is None:
            await lab.jog(UP)
        else:
            await lab.grade(grade)
        for _ in range(30):
            await asyncio.sleep(0.1)
            f = lab.status_fields()
            if f["fault"] or abs(f["pot"] - start) > 250:
                break
    finally:
        await lab.stop()
        await lab.set("invert_direction", 0)
    await asyncio.sleep(0.6)
    s = lab.samples[:]
    save("wrongway", s)
    f = lab.status_fields()
    driven = [x for x in s if x.drive]
    pots = [x.pot for x in s]
    print(f"{'jog up' if grade is None else f'grade {grade:+.1f} %'} with the direction inverted, drive level up to {max((x.duty for x in driven), default=0):.0f} %:"
          f" driven for {len(driven) / 100:.2f} s, pot {start} -> {f['pot']} (lowest {min(pots)}, highest {max(pots)}), fault code {f['fault']}")
    print("PASS" if f["fault"] == 5 and abs(f["pot"] - start) < 200 else "FAIL")
    await lab.clear_fault()
    await asyncio.sleep(0.3)
    print("after clearing:", lab.status_fields())


async def exp_soak(lab: Lab, args) -> None:
    """Many varied positioning moves, stopping at the first fault: soak [moves] [seed]."""
    import random
    count = int(args[0]) if args else 200
    rng = random.Random(int(args[1]) if len(args) > 1 else 1)
    to_pot = await grade_to_pot(lab)
    await lab.trace(True)
    errors, retreats, done, cut_short = [], [], 0, 0
    grade = 0.0
    for i in range(count):
        kind = rng.random()
        step = rng.choice([0.2, 0.5, 1, 1, 2, 3, 5, 8]) * rng.choice([-1, 1])
        grade = max(-8.0, min(12.0, grade + step))
        mark = len(lab.samples)
        await lab.grade(grade)
        if kind < 0.2:
            await asyncio.sleep(rng.uniform(0.1, 0.6))
            cut_short += 1
        else:
            await wait_stopped(lab, quiet=rng.choice([0.3, 0.3, 0.6, 1.2]), timeout=9)
        part = lab.samples[mark:]
        for seg in segments(part):
            up = seg[0].drive == UP
            best, worst = seg[0].pot, 0
            for x in seg:
                best = max(best, x.pot) if up else min(best, x.pot)
                worst = max(worst, (best - x.pot) if up else (x.pot - best))
            retreats.append(worst)
        if kind >= 0.2 and part:
            errors.append(abs(mean(x.pot for x in part[-20:]) - to_pot(grade)))
        done += 1
        f = lab.status_fields()
        if f["fault"]:
            print(f"FAULT code {f['fault']} after move {done} (to {grade:+.1f} %), driver bits {f['drv']:#04x}; stopping")
            break
    save("soak", lab.samples[:])
    errors.sort()
    print(f"{done} moves ({cut_short} interrupted by the next command), {len(retreats)} driven stretches, {gaps(lab.samples)} trace gaps")
    print(f"landing error: mean {mean(errors):.1f}, 95th percentile {errors[int(len(errors) * 0.95) - 1]:.1f}, worst {errors[-1]:.1f} counts")
    print(f"furthest the mast went against the commanded direction in any stretch: {max(retreats)} counts (cut-off at 80)")
    print("end:", lab.status_fields())
    await lab.grade(0)
    await wait_stopped(lab)


SETTINGS = f"6f6b0007{BASE}"


async def grade_to_pot(lab: Lab):
    """The firmware's grade model with the calibration stored on the device."""
    d = bytes(await lab.c.read_gatt_char(SETTINGS))
    wheelbase, level, pot_min, pot_max = struct.unpack("<HHHH", d[10:18])

    def f(percent: float) -> float:
        h = (level / 10 + percent * 100 * wheelbase / 10000) / 0.996
        return pot_min + (min(max(h, 238.4), 535.2) - 238.4) * (pot_max - pot_min) / 296.8
    return f


async def wait_stopped(lab: Lab, quiet: float = 0.8, timeout: float = 14) -> None:
    end = time.monotonic() + timeout
    await asyncio.sleep(0.25)
    while time.monotonic() < end:
        await asyncio.sleep(0.05)
        tail = lab.samples[-int(quiet * 100):]
        if len(tail) >= quiet * 100 and not any(x.drive for x in tail):
            return


async def run_steps(lab: Lab, name: str, grades: list[float], interrupt: dict | None = None) -> dict:
    """Commands each grade in turn and measures how the mast gets there."""
    to_pot = await grade_to_pot(lab)
    await lab.trace(True)
    marks = []
    for g in grades:
        marks.append((len(lab.samples), g))
        await lab.grade(g)
        if interrupt and g in interrupt:
            await asyncio.sleep(interrupt[g])
        else:
            await wait_stopped(lab)
    s = lab.samples[:]
    save(name, s)
    print(f"{name}: {len(s)} samples, {gaps(s)} gaps, {len(s) / max(s[-1].t - s[0].t, 0.01):.0f} per second")
    print("  target   pot    dist   time  moves  overshoot  final error  peak speed")
    total = dict(time=0.0, moves=0, overshoot=0.0, error=0.0, n=0)
    for (a, g), (b, _) in zip(marks, marks[1:] + [(len(s), 0)]):
        if interrupt and g in interrupt:
            continue
        part = s[a:b]
        target = to_pot(g)
        start_pot = mean(x.pot for x in part[:5])
        sign = 1 if target > start_pot else -1
        driving = [i for i, x in enumerate(part) if x.drive]
        if not driving:
            print(f"  {g:+6.1f}  {target:6.1f}  no move (start {start_pot:.0f})")
            continue
        duration = (driving[-1] - driving[0] + 1) / 100
        moves = len(segments(part))
        over = max(0.0, max((x.pot - target) * sign for x in part))
        final = mean(x.pot for x in part[-40:]) - target
        v = max(abs(part[i + 10].pot - part[i].pot) * 10 for i in range(0, max(1, len(part) - 10)))
        print(f"  {g:+6.1f}  {target:6.1f}  {abs(target - start_pot):5.0f}  {duration:5.2f}  {moves:5d}  {over:9.1f}  {final:+11.1f}  {v:10.0f}")
        total["time"] += duration
        total["moves"] += moves
        total["overshoot"] += over
        total["error"] += abs(final)
        total["n"] += 1
    n = max(total["n"], 1)
    print(f"  sum of times {total['time']:.2f} s, driving stretches {total['moves']}, mean overshoot {total['overshoot'] / n:.1f},"
          f" mean |final error| {total['error'] / n:.1f} counts")
    return total


STEP_GRADES = [0, 1, 0, 5, 0, -5, 0, 0.5, 0, 10, 0, 0.2, 0, -2, 3, 0]


async def exp_steps(lab: Lab, args) -> None:
    """Step responses to a fixed list of grades; extra args are name=value parameters and r<reg>=<hex> registers."""
    name = "steps"
    for a in args:
        if a.startswith("as="):
            name = a[3:]
        elif a[0] == "r" and a[1:a.index("=")].isdigit():
            await lab.wreg(int(a[1:a.index("=")]), int(a.split("=")[1], 16))
        else:
            k, v = a.split("=")
            await lab.set(k, int(v))
    await lab.grade(0)
    await asyncio.sleep(1)
    await lab.settle()
    await run_steps(lab, name, STEP_GRADES)
    await run_steps(lab, name + "-reversal", [8, 0], interrupt={8: 0.7})
    print("end:", lab.status_fields())


# ---- low speeds, creep and load -------------------------------------------------------------------------------------
# These three are run twice, with label=empty and label=rider: once with nobody on the bike and once with the
# rider sitting on it without pedalling. `report empty rider` then compares the two.

import json

WINDOW = (-3.0, 8.0)   # grades the mast stays within, percent


def options(args, **defaults):
    """name=value arguments as a dict over the defaults; the rest as a list."""
    opts, rest = dict(defaults), []
    for a in args:
        k, _, v = a.partition("=")
        if _ and k in opts:
            opts[k] = type(defaults[k])(v)
        else:
            rest.append(a)
    return opts, rest


def slope(samples) -> float:
    """Counts per second: the least-squares slope of the pot over the samples."""
    n = len(samples)
    if n < 5:
        return 0.0
    mt, mp = mean(s.t for s in samples), mean(s.pot for s in samples)
    den = sum((s.t - mt) ** 2 for s in samples)
    return sum((s.t - mt) * (s.pot - mp) for s in samples) / den if den else 0.0


def speed_ripple(samples, window: int = 10) -> float:
    """RMS deviation of the speed over `window` ticks from its mean, counts per second."""
    v = [(b.pot - a.pot) / (b.t - a.t) for a, b in zip(samples[::window // 2], samples[window::window // 2]) if b.t > a.t]
    if len(v) < 3:
        return 0.0
    m = mean(v)
    return mean((x - m) ** 2 for x in v) ** 0.5


def longest_pause(samples) -> float:
    """The longest time the pot went without advancing by a count, seconds."""
    if not samples:
        return 0.0
    sign = 1 if samples[-1].pot >= samples[0].pot else -1
    best, since, far = 0.0, samples[0].t, samples[0].pot * sign
    for s in samples:
        if s.pot * sign >= far + 1:
            far, since = s.pot * sign, s.t
        best = max(best, s.t - since)
    return best


def stop_on_fault(lab: Lab, name: str) -> None:
    f = lab.status_fields()
    if f["fault"]:
        save(name, lab.samples[:])
        sys.exit(f"FAULT code {f['fault']} at pot {f['pot']}, driver bits {f['drv']:#04x}. It is left latched and the trace is in"
                 f" experiments/{name}.csv. Check the mast before clearing it.")


async def go(lab: Lab, percent: float) -> None:
    await lab.grade(percent)
    await wait_stopped(lab, quiet=0.5)


async def make_room(lab: Lab, to_pot, direction: int, counts: float) -> None:
    """Moves to the far end of the window if a move of `counts` in `direction` would leave it."""
    pot = lab.samples[-1].pot if lab.samples else lab.status_fields()["pot"]
    low, high = to_pot(WINDOW[0]), to_pot(WINDOW[1])
    if direction == UP and pot + counts > high:
        await go(lab, WINDOW[0] + 0.5)
    elif direction == DOWN and pot - counts < low:
        await go(lab, WINDOW[1] - 0.5)


def write_summary(name: str, summary: dict) -> None:
    OUT.mkdir(exist_ok=True)
    (OUT / f"{name}.json").write_text(json.dumps(summary, indent=1))
    print(f"saved experiments/{name}.csv and .json")


DIRECTIONS = ((UP, "up"), (DOWN, "down"))


async def exp_lowspeed(lab: Lab, args) -> None:
    """Which drive levels start the mast and which keep it moving, 4 to 14 %: lowspeed label=<name> [kick=<% that surely moves it>]."""
    opts, _ = options(args, label="run", kick=14.0)
    name = f"lowspeed-{opts['label']}"
    to_pot = await grade_to_pot(lab)
    await lab.trace(True)
    await go(lab, 2.5)
    rest = {"up": {}, "down": {}}
    levels = [4 + 0.5 * i for i in range(21)]
    print("from rest, 2 s at each level          up: speed  ripple  starts after      down: speed  ripple  starts after")
    for level in levels:
        await lab.level(level)
        row = []
        for direction, key in DIRECTIONS:
            await make_room(lab, to_pot, direction, 250)
            mark = len(lab.samples)
            await jog_for(lab, direction, 2.0)
            await asyncio.sleep(0.5)
            stop_on_fault(lab, name)
            part = lab.samples[mark:]
            seg = max(segments(part), key=len, default=[])
            moved = abs(seg[-1].pot - seg[0].pot) if seg else 0
            steady = seg[len(seg) // 2:]
            r = dict(moved=moved, speed=abs(slope(steady)) if moved >= 4 else 0.0, ripple=speed_ripple(steady) if moved >= 4 else 0.0,
                     onset=onset(seg, 0, counts=3) if moved >= 4 else None)
            rest[key][f"{level:.1f}"] = r
            row.append(f"{r['speed']:9.1f} {r['ripple']:7.1f} {'' if r['onset'] is None else format(r['onset'], '.2f') + ' s':>13s}")
        print(f"  {level:5.1f} %                    {row[0]}        {row[1]}")

    # While moving: get going at a level that surely moves it, then step the level down.
    plans = [[opts["kick"], 12, 10, 9, 8, 7], [max(opts["kick"] - 4, 10), 7, 6.5, 6, 5.5, 5, 4.5]]
    moving = {"up": {}, "down": {}}
    for direction, key in DIRECTIONS:
        for plan in plans:
            await make_room(lab, to_pot, direction, 450)
            await lab.level(plan[0])
            mark = len(lab.samples)
            await lab.jog(direction)
            await asyncio.sleep(0.8 if plan is plans[1] else 1.2)
            for level in plan[1:]:
                await lab.level(level)
                await asyncio.sleep(1.0)
            await lab.stop()
            await asyncio.sleep(0.5)
            stop_on_fault(lab, name)
            seg = max(segments(lab.samples[mark:]), key=len, default=[])
            for level in plan[1:] if plan is plans[1] else plan:
                at = [x for x in seg if abs(x.level - level) <= 0.12]
                at = at[30:]
                moved = abs(at[-1].pot - at[0].pot) if at else 0
                moving[key][f"{level:.1f}"] = dict(speed=abs(slope(at)) if moved >= 3 else 0.0, ripple=speed_ripple(at) if moved >= 3 else 0.0)
    print("while moving, about 1 s at each level   up: speed  ripple      down: speed  ripple")
    for level in sorted({float(k) for d in moving.values() for k in d}, reverse=True):
        cells = [moving[key].get(f"{level:.1f}", dict(speed=0, ripple=0)) for _, key in DIRECTIONS]
        print(f"  {level:5.1f} %                       {cells[0]['speed']:9.1f} {cells[0]['ripple']:7.1f}          {cells[1]['speed']:9.1f} {cells[1]['ripple']:7.1f}")
    summary = dict(kind="lowspeed", label=opts["label"], firmware=lab.version, from_rest=rest, while_moving=moving)
    for _, key in DIRECTIONS:
        starts = [float(k) for k, r in rest[key].items() if r["moved"] >= 4]
        keeps = [float(k) for k, r in moving[key].items() if r["speed"] > 0]
        summary[f"starts_{key}"] = min(starts, default=None)
        summary[f"keeps_{key}"] = min(keeps, default=None)
        print(f"{key}: the lowest level that starts the mast is {summary[f'starts_{key}']} %, the lowest that keeps it moving is {summary[f'keeps_{key}']} %")
    await go(lab, 0)
    save(name, lab.samples[:])
    write_summary(name, summary)


async def creep_run(lab: Lab, to_pot, name: str, rate: float, direction: int, seconds: float) -> dict:
    """One creep at `rate` counts per second, measured from 1.5 s after its start."""
    await make_room(lab, to_pot, direction, rate * seconds + 60)
    await asyncio.sleep(0.3)
    mark = len(lab.samples)
    await lab.creep(rate if direction == UP else -rate, seconds)
    await asyncio.sleep(seconds + 0.6)
    stop_on_fault(lab, name)
    seg = max(segments(lab.samples[mark:]), key=len, default=[])
    if len(seg) < 200:
        return dict(rate=rate, ran=len(seg) / 100, speed=0.0, ripple=0.0, rms=0.0, worst=0.0, pause=0.0, level=0.0, level_sd=0.0, top=0.0)
    sign = 1 if direction == UP else -1
    t0, p0 = seg[0].t, seg[0].pot
    body = seg[150:]
    errors = [rate * (x.t - t0) - (x.pot - p0) * sign for x in body]
    levels = [x.level for x in body]
    return dict(rate=rate, ran=len(seg) / 100, speed=abs(slope(body)), ripple=speed_ripple(body, 20), rms=mean(e * e for e in errors) ** 0.5,
                worst=max(abs(e) for e in errors), pause=longest_pause(body), level=mean(levels), level_sd=stdev(levels), top=max(x.level for x in seg))


CREEP_HEAD = "  rate  dir    speed  ripple   behind: rms  worst   longest pause   drive level: mean   sd   top"


def creep_line(r: dict, key: str) -> str:
    return (f"  {r['rate']:4.0f}  {key:4s} {r['speed']:7.1f} {r['ripple']:7.1f} {r['rms']:13.1f} {r['worst']:6.1f} {r['pause']:13.2f} s"
            f" {r['level']:19.2f} {r['level_sd']:4.2f} {r['top']:5.1f}")


async def exp_creep(lab: Lab, args) -> None:
    """The mast following a slowly moving reference, 5 to 70 counts per second: creep label=<name> [sweep] [creep_kp= creep_ki= creep_start_duty= creep_max_duty=]."""
    opts, rest = options(args, label="run", creep_kp=DEFAULTS["creep_kp"], creep_ki=DEFAULTS["creep_ki"],
                         creep_start_duty=DEFAULTS["creep_start_duty"], creep_max_duty=DEFAULTS["creep_max_duty"])
    name = f"creep-{opts['label']}"
    to_pot = await grade_to_pot(lab)
    await lab.trace(True)
    await go(lab, 2.5)
    for k in ("creep_kp", "creep_ki", "creep_start_duty", "creep_max_duty"):
        await lab.set(k, opts[k])
    print("rates and speeds in counts per second (92 counts are 1 % of grade), distances in counts, drive levels in %;")
    print("a ripple of about 4 and a distance behind of about 0.7 are the position sensor's noise")
    print(CREEP_HEAD)
    runs = {"up": [], "down": []}
    for rate in (5, 10, 20, 40, 70):
        for direction, key in DIRECTIONS:
            r = await creep_run(lab, to_pot, name, rate, direction, 7.0 if rate < 70 else 6.0)
            runs[key].append(r)
            print(creep_line(r, key))
    summary = dict(kind="creep", label=opts["label"], firmware=lab.version, gains={k: opts[k] for k in opts if k != "label"}, runs=runs)
    if "sweep" in rest:
        print("gains, at 10 and 20 counts per second upwards")
        summary["sweep"] = []
        for kp in (25, 50, 100):
            for ki in (100, 200, 400):
                await lab.set("creep_kp", kp)
                await lab.set("creep_ki", ki)
                for rate in (10, 20):
                    r = await creep_run(lab, to_pot, name, rate, UP, 6.0)
                    summary["sweep"].append(dict(kp=kp, ki=ki, **r))
                    print(f"  kp {kp:3d} ki {ki:3d}" + creep_line(r, "up"))
    await go(lab, 0)
    save(name, lab.samples[:])
    write_summary(name, summary)


# Counts per second at each drive level on the development unit with nothing on the mast; only used to size the jogs.
EXPECTED_SPEED = {8: 30, 10: 45, 12: 62, 15: 88, 20: 127, 25: 160, 30: 207, 40: 286, 50: 364, 60: 440, 80: 597, 100: 745}
SMALL_MOVES = [0.2] * 12 + [0.5] * 6 + [1.0] * 4 + [3.0] * 2


async def exp_load(lab: Lab, args) -> None:
    """Speed at each drive level, and how small positioning moves go: load label=<name>."""
    opts, _ = options(args, label="run")
    name = f"load-{opts['label']}"
    to_pot = await grade_to_pot(lab)
    await lab.trace(True)
    await go(lab, 2.5)
    speeds = {"up": {}, "down": {}}
    print("drive level    up: speed  ripple     down: speed  ripple     (counts per second)")
    for level, expected in EXPECTED_SPEED.items():
        await lab.level(level)
        seconds = min(1.5, 350 / expected + 0.3)
        row = []
        for direction, key in DIRECTIONS:
            await make_room(lab, to_pot, direction, expected * seconds * 1.3 + 40)
            mark = len(lab.samples)
            await jog_for(lab, direction, seconds)
            await asyncio.sleep(0.6)
            stop_on_fault(lab, name)
            seg = max(segments(lab.samples[mark:]), key=len, default=[])
            top = [x for x in seg if abs(x.level - level) <= 0.12][8:]
            r = dict(speed=abs(slope(top)), ripple=speed_ripple(top), coast=abs(lab.samples[-1].pot - seg[-1].pot) if seg else 0)
            speeds[key][str(level)] = r
            row.append(f"{r['speed']:9.1f} {r['ripple']:7.1f}")
        print(f"  {level:5.0f} %     {row[0]}        {row[1]}")

    await go(lab, 2.5)
    for k in ("jog_duty", "jog_duty_fine"):
        await lab.set(k, DEFAULTS[k])
    lab.fine_jog = False
    grade, moves = 2.5, []
    print("small moves      size  dir   time   top level  starts after  lands off by   (the level asked for is 12 % plus 0.25 % per count)")
    for i, size in enumerate(SMALL_MOVES):
        # up, up, down, down: every second move continues in the same direction, the others reverse.
        direction = UP if i % 4 < 2 else DOWN
        grade += size if direction == UP else -size
        mark = len(lab.samples)
        await lab.grade(grade)
        await wait_stopped(lab, quiet=0.6)
        stop_on_fault(lab, name)
        part = lab.samples[mark:]
        seg = max(segments(part), key=len, default=[])
        target = to_pot(grade)
        if not seg:
            continue
        asked = DEFAULTS["duty_min"] + abs(target - seg[0].pot) * DEFAULTS["duty_per_count"] / 100
        m = dict(size=size, dir="up" if direction == UP else "down", time=len(seg) / 100, top=max(x.level for x in seg), asked=asked,
                 onset=onset(seg, 0, counts=3), error=mean(x.pot for x in part[-30:]) - target, stretches=len(segments(part)))
        moves.append(m)
        print(f"               {size:5.1f} %  {m['dir']:4s} {m['time']:5.2f} s {m['top']:8.1f} % {'' if m['onset'] is None else format(m['onset'], '.2f') + ' s':>12s} {m['error']:+10.1f}"
              + ("   boosted" if m["top"] > asked + 1.5 else ""))
    boosted = sum(1 for m in moves if m["top"] > m["asked"] + 1.5)
    print(f"{boosted} of {len(moves)} small moves needed more than the level they asked for")
    await go(lab, 0)
    save(name, lab.samples[:])
    write_summary(name, dict(kind="load", label=opts["label"], firmware=lab.version, speeds=speeds, moves=moves))


def follow_profile() -> list[tuple[str, list[float]]]:
    """(label, grade for each second) of a ride with slow and fast slopes, ripple, steps and a rolling road."""
    import math
    import random
    rng = random.Random(1)
    segs, g = [], 0.0

    def ramp(label: str, secs: int, rate: float) -> None:
        nonlocal g
        pts = []
        for _ in range(secs):
            g += rate
            pts.append(g)
        segs.append((label, pts + [g] * 3))

    ramp("slope +0.05 %/s", 30, 0.05)
    ramp("slope +0.15 %/s", 20, 0.15)
    ramp("slope +0.3 %/s", 15, 0.3)
    segs.append(("ripple +-0.15 %", [g + rng.uniform(-0.15, 0.15) for _ in range(20)]))
    ramp("slope -0.3 %/s", 25, -0.3)
    ramp("slope -0.8 %/s", 8, -0.8)
    ramp("slope +2 %/s", 6, 2.0)
    ramp("slope -1.5 %/s", 8, -1.5)
    for to in (5, -2, 8, 0):
        g = float(to)
        segs.append((f"step to {to:+d} %", [g] * 6))
    segs.append(("rolling road", [3 + 2.5 * math.sin(t / 5) + 0.6 * math.sin(t / 1.3) for t in range(40)]))
    segs.append(("back to 0 %", [0.0] * 8))
    return segs


async def exp_follow(lab: Lab, args) -> None:
    """The mast following a ride sent as a riding app would send it, over FTMS: follow label=<name>."""
    opts, _ = options(args, label="run")
    name = f"follow-{opts['label']}"
    c = lab.c
    original = bytes(await c.read_gatt_char(SETTINGS))
    wheelbase, level, pot_min, pot_max = struct.unpack("<HHHH", original[10:18])
    to_grade = lambda pot: ((238.4 + (pot - pot_min) * 296.8 / (pot_max - pot_min)) * 0.996 - level / 10) * 100 / wheelbase
    await lab.trace(True)
    await go(lab, 0)
    # Nobody pedals during the run, and the mast must not go level meanwhile. The intensities are set to
    # 100 % so that the mast goes where the ride says.
    changed = bytearray(original)
    changed[4] = 0
    changed[1] = 100
    changed[18:22] = struct.pack("<HH", 100, 100)
    summary = dict(kind="follow", label=opts["label"], firmware=lab.version, segments=[])
    sim = lambda g: struct.pack("<BhhBB", 0x11, 0, round(g * 100), 40, 51)
    try:
        await c.write_gatt_char(SETTINGS, bytes(changed), response=True)
        await c.start_notify(FTMS_CONTROL_POINT, lambda *_: None)
        await c.write_gatt_char(FTMS_CONTROL_POINT, b"\x00", response=True)
        await lab.cmd(b"\x05\x00")
        await c.write_gatt_char(FTMS_CONTROL_POINT, sim(0), response=True)
        await asyncio.sleep(2)
        print("segment                 s  starts  on %  top level  mean / max off the app's grade  longest pause while driving")
        for label, grades in follow_profile():
            mark, sent = len(lab.samples), []
            for g in grades:
                g = min(max(g, WINDOW[0]), WINDOW[1])
                sent.append((len(lab.samples), g))
                started = time.monotonic()
                await c.write_gatt_char(FTMS_CONTROL_POINT, sim(g), response=True)
                await asyncio.sleep(max(0.0, 1.0 - (time.monotonic() - started)))
                stop_on_fault(lab, name)
            part = lab.samples[mark:]
            runs = segments(part)
            off, at = [], 0
            for i, x in enumerate(part, start=mark):
                while at + 1 < len(sent) and sent[at + 1][0] <= i:
                    at += 1
                off.append(abs(to_grade(x.pot) - sent[at][1]))
            seg = dict(label=label, seconds=len(grades), starts=len(runs), on=100 * sum(1 for x in part if x.drive) / max(len(part), 1),
                       top=max((x.level for x in part), default=0.0), off_mean=mean(off), off_max=max(off, default=0.0),
                       pause=max((longest_pause(r) for r in runs), default=0.0), longest=max((len(r) for r in runs), default=0) / 100)
            summary["segments"].append(seg)
            print(f"{label:20s} {seg['seconds']:4d} {seg['starts']:7d} {seg['on']:5.0f} {seg['top']:9.1f} % {seg['off_mean']:9.2f} / {seg['off_max']:4.2f} %"
                  f" {seg['pause']:22.2f} s")
        await asyncio.sleep(1)
        runs = segments(lab.samples)
        print(f"whole ride: {len(runs)} driven stretches, the longest {max((len(r) for r in runs), default=0) / 100:.0f} s")
    finally:
        await lab.cmd(b"\x06")
        await c.write_gatt_char(SETTINGS, original, response=True)
        print("settings restored" if bytes(await c.read_gatt_char(SETTINGS)) == original else "SETTINGS NOT RESTORED")
    await wait_stopped(lab, quiet=0.6)
    save(name, lab.samples[:])
    write_summary(name, summary)


def report(labels: list[str]) -> None:
    """Compares the saved results of two or more labels, without a Climb."""
    if not labels:
        sys.exit("report needs the labels to compare, for example: report empty rider")
    def load(kind: str, label: str):
        path = OUT / f"{kind}-{label}.json"
        return json.loads(path.read_text()) if path.exists() else None

    cell = lambda v, f="{:.0f}": "    -" if v is None else f.format(v).rjust(5)
    data = {label: load("load", label) for label in labels}
    if all(data.values()):
        print("speed in counts per second by drive level:  " + "   ".join(f"{label} up / down" for label in labels))
        for level in map(str, EXPECTED_SPEED):
            print(f"  {level:>4s} %                                    " + "   ".join(
                f"{cell(d['speeds']['up'][level]['speed'])} / {cell(d['speeds']['down'][level]['speed'])}".ljust(len(label) + 10)
                for label, d in data.items()))
        for label, d in data.items():
            for size in sorted({m["size"] for m in d["moves"]}):
                for way in ("up", "down"):
                    ms = [m for m in d["moves"] if m["size"] == size and m["dir"] == way]
                    if ms:
                        print(f"  {label}: {size} % moves {way}: {mean(m['time'] for m in ms):.2f} s, top level {mean(m['top'] for m in ms):.1f} %,"
                              f" {sum(1 for m in ms if m['top'] > m['asked'] + 1.5)} of {len(ms)} boosted,"
                              f" off by {mean(abs(m['error']) for m in ms):.1f} counts")
    data = {label: load("lowspeed", label) for label in labels}
    if all(data.values()):
        for label, d in data.items():
            print(f"  {label}: starts at {d['starts_up']} % up and {d['starts_down']} % down; keeps moving down to {d['keeps_up']} % up and"
                  f" {d['keeps_down']} % down")
    data = {label: load("follow", label) for label in labels}
    if all(data.values()):
        print("following: starts, share of time driving, top level, mean distance from the app's grade, longest pause")
        for i, first in enumerate(next(iter(data.values()))["segments"]):
            print(f"  {first['label']:20s} " + "   ".join(
                f"{label}: {d['segments'][i]['starts']:3d} {d['segments'][i]['on']:4.0f} % {d['segments'][i]['top']:5.1f} %"
                f" {d['segments'][i]['off_mean']:.2f} % {d['segments'][i]['pause']:.2f} s" for label, d in data.items()))
    data = {label: load("creep", label) for label in labels}
    if all(data.values()):
        print("creep: speed, ripple, rms behind, longest pause")
        for label, d in data.items():
            for way in ("up", "down"):
                for r in d["runs"][way]:
                    print(f"  {label} {way:4s} at {r['rate']:3.0f}: {r['speed']:5.1f}  {r['ripple']:5.1f}  {r['rms']:5.1f}  {r['pause']:.2f} s  at {r['level']:.1f} %")


EXPERIMENTS = {k[4:]: v for k, v in list(globals().items()) if k.startswith("exp_")}


async def main(argv: list[str]) -> None:
    if argv and argv[0] == "report":
        report(argv[1:])
        return
    if not argv or argv[0] not in EXPERIMENTS:
        print(__doc__)
        for name, f in EXPERIMENTS.items():
            print(f"  {name:12s} {f.__doc__}")
        print(f"  {'report':12s} {report.__doc__}")
        return
    lab = await Lab.open()
    print("firmware", lab.version)
    try:
        await EXPERIMENTS[argv[0]](lab, argv[1:])
    finally:
        await lab.close()


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1:]))
