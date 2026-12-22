"""Runs the bootstrap's install step under emulation on a copy of a real flash
dump and checks the flash layout it leaves behind.

uv run --with unicorn python -I fw/tools/test_bootstrap.py backups/<dir>/flash.bin

The directory must also hold ficr.bin and uicr.bin, as fw/tools/backup.sh writes.

Needs fw/target/openclimb*.bin from fw/tools/make-image.sh. Nothing touches a
device; the dump is only read.
"""
import struct
import sys
import zlib
from pathlib import Path

from unicorn import Uc, UcError, UC_ARCH_ARM, UC_MODE_THUMB, UC_MODE_MCLASS, UC_HOOK_INTR, UC_HOOK_MEM_WRITE
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_SP

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "fw" / "target"
FLASH = 0x80000
PAGE = 0x1000
IMAGE = 0x29000
APP_HEAD = 0x41000
HEAD_MAX = 0x77000 - APP_HEAD
TAIL_DEST = APP_HEAD + HEAD_MAX
MAGIC = 0x4E494B4F


class Machine:
    ficr = b""
    uicr = b""

    def __init__(self, flash: bytes):
        self.uc = uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        try:
            from unicorn.arm_const import UC_CPU_ARM_CORTEX_M4
            uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M4)
        except Exception:
            pass
        uc.mem_map(0, FLASH)
        uc.mem_write(0, flash)
        uc.mem_map(0x2000_0000, 0x10000)
        uc.mem_map(0x1000_0000, 0x2000)
        uc.mem_write(0x1000_0000, b"\xff" * 0x2000)
        uc.mem_write(0x1000_0000, self.ficr)
        uc.mem_write(0x1000_1000, self.uicr)
        uc.mmio_map(0x4000_0000, 0x30000, self.periph_read, None, self.periph_write, None)
        uc.mem_map(0x5000_0000, 0x1000)
        uc.mem_map(0xF000_0000, 0x1000)
        uc.mmio_map(0xE000_0000, 0x100000, self.ppb_read, None, self.ppb_write, None)
        uc.hook_add(UC_HOOK_MEM_WRITE, self.flash_write, begin=0, end=FLASH - 1)
        uc.hook_add(UC_HOOK_INTR, self.intr)
        self.config = 0
        self.ppb = {}
        self.vtor = 0
        self.pets = 0
        self.errors = []
        self.erased = []
        self.stop = None

    watchdog_running = 1

    def periph_read(self, uc, off, size, _):
        addr = 0x4000_0000 + off
        if 0x100 <= off % 0x1000 < 0x200:
            return 1  # events: clocks started, operations done
        return {0x4001_E400: 1, 0x4001_0400: self.watchdog_running, 0x4001_0508: 1}.get(addr, 0)

    def periph_write(self, uc, off, size, value, _):
        addr = 0x4000_0000 + off
        if addr == 0x4001_E504:
            self.config = value
        elif addr == 0x4001_E508:
            if self.config != 2 or value % PAGE or value >= FLASH:
                self.errors.append(f"bad erase {value:#x} with CONFIG {self.config}")
            else:
                uc.mem_write(value, b"\xff" * PAGE)
                self.erased.append(value)
        elif addr == 0x4001_0600:
            if value == 0x6E524635:
                self.pets += 1

    def ppb_read(self, uc, off, size, _):
        return self.ppb.get(off, 0)

    def ppb_write(self, uc, off, size, value, _):
        self.ppb[off] = value
        addr = 0xE000_0000 + off
        if addr == 0xE000_ED08:
            self.vtor = value
        elif addr == 0xE000_ED0C and value >> 16 == 0x05FA and value & 4:
            self.stop = f"reset from {self.uc.reg_read(UC_ARM_REG_PC):#x}"
            uc.emu_stop()

    def flash_write(self, uc, access, addr, size, value, _):
        old = struct.unpack("<I", uc.mem_read(addr & ~3, 4))[0]
        if self.config != 1 or size != 4 or addr % 4:
            self.errors.append(f"bad flash write {addr:#x} size {size} CONFIG {self.config}")
        elif old != 0xFFFFFFFF:
            self.errors.append(f"write to unerased word {addr:#x}")

    svc_returns_zero = False

    def intr(self, uc, intno, _):
        pc = uc.reg_read(UC_ARM_REG_PC)
        insn = struct.unpack("<H", uc.mem_read(pc - 2, 2))[0]
        if intno == 2 and self.svc_returns_zero:
            from unicorn.arm_const import UC_ARM_REG_R0
            uc.reg_write(UC_ARM_REG_R0, 0)
            return
        self.stop = f"svc {insn & 0xFF:#x}" if intno == 2 else f"exception {intno} at {pc:#x}"
        uc.emu_stop()

    def boot(self, base=IMAGE, until=None):
        if until is not None:
            from unicorn import UC_HOOK_CODE

            def reached(uc, address, size, _):
                self.stop = "reached"
                uc.emu_stop()
            self.uc.hook_add(UC_HOOK_CODE, reached, begin=until, end=until + 1)
        sp, reset = struct.unpack("<II", self.uc.mem_read(base, 8))
        self.uc.reg_write(UC_ARM_REG_SP, sp)
        try:
            self.uc.emu_start(reset, 0xFFFFFFFF, count=400_000_000)
        except UcError as e:
            self.stop = f"{e} at {self.uc.reg_read(UC_ARM_REG_PC):#x}"
        return self.stop

    def read(self, addr, n):
        return bytes(self.uc.mem_read(addr, n))


def program(flash: bytearray, addr: int, data: bytes):
    first, last = addr - addr % PAGE, addr + len(data)
    for p in range(first, last, PAGE):
        flash[p:p + PAGE] = b"\xff" * PAGE
    flash[addr:addr + len(data)] = data


def prepared(dump: bytes, corrupt_bl=False, record=True):
    bootstrap = (TARGET / "openclimb-bootstrap.bin").read_bytes()
    bl = (TARGET / "openclimb-bootloader.bin").read_bytes()
    app = (TARGET / "openclimb.bin").read_bytes()
    flash = bytearray(dump)
    program(flash, IMAGE, bootstrap)
    end = (IMAGE + len(bootstrap) + PAGE - 1) // PAGE * PAGE
    rec, bl_stage = end, end + PAGE
    tail_stage = bl_stage + 0x4000
    head, tail = app[:HEAD_MAX], app[HEAD_MAX:]
    staged = bytearray(bl)
    if corrupt_bl:
        staged[len(bl) // 2] ^= 0x01
    program(flash, bl_stage, bytes(staged))
    program(flash, APP_HEAD, head)
    program(flash, tail_stage, tail)
    words = [MAGIC, len(bl), zlib.crc32(bl), len(app), zlib.crc32(app)]
    words.append(zlib.crc32(struct.pack("<5I", *words)))
    if record:
        program(flash, rec, struct.pack("<6I", *words))
    return bytes(flash), bl, app, head, tail, rec


def check(name, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {name}{': ' + detail if detail and not ok else ''}")
    return ok


def main():
    dump = Path(sys.argv[1]).read_bytes()
    Machine.ficr = (Path(sys.argv[1]).parent / "ficr.bin").read_bytes()
    Machine.uicr = (Path(sys.argv[1]).parent / "uicr.bin").read_bytes()
    results = []

    flash, bl, app, head, tail, rec = prepared(dump)
    m = Machine(flash)
    stop = m.boot()
    results += [
        check("install ends in a reset", stop.startswith("reset"), stop),
        check("no illegal flash operations", not m.errors, "; ".join(m.errors[:3])),
        check("vector table moved off the MBR", m.vtor == IMAGE, hex(m.vtor)),
        check("watchdog fed", m.pets > 0),
        check("openclimb bootloader at 0x0", m.read(0, len(bl)) == bl),
        check("bootloader page tail erased", m.read(len(bl), 0x4000 - len(bl)) == b"\xff" * (0x4000 - len(bl))),
        check("state asks for a swap", m.read(0x4000, 4) == b"\xf0" * 4 and m.read(0x4004, PAGE - 4) == b"\xff" * (PAGE - 4)),
        check("application head in the update slot", m.read(APP_HEAD, len(head)) == head),
        check("application tail over Wahoo's configuration and bootloader", m.read(TAIL_DEST, len(tail)) == tail),
        check("rest of the update slot erased", m.read(TAIL_DEST + len(tail), 0x7E000 - TAIL_DEST - len(tail)) == b"\xff" * (0x7E000 - TAIL_DEST - len(tail))),
        check("staging left Wahoo's configuration alone", flash[0x77000:0x79000] == dump[0x77000:0x79000]),
        check("settings pages erased", m.read(0x7E000, 2 * PAGE) == b"\xff" * 2 * PAGE),
        check("bootstrap image untouched", m.read(IMAGE, rec - IMAGE) == flash[IMAGE:rec]),
        check("nothing else erased", set(m.erased) <= set(range(0, 0x5000, PAGE)) | set(range(TAIL_DEST, 0x80000, PAGE)),
              str([hex(p) for p in m.erased])),
    ]
    swapped = bytearray(m.read(0, FLASH))

    flash, *_ , rec = prepared(dump, corrupt_bl=True)
    m = Machine(flash)
    stop = m.boot()
    results += [
        check("damaged staging: carries on to Bluetooth", stop == "svc 0x10", stop),
        check("damaged staging: only the record erased", m.erased == [rec], str([hex(p) for p in m.erased])),
        check("damaged staging: MBR intact", m.read(0, PAGE) == dump[:PAGE]),
    ]

    flash, *_ = prepared(dump, record=False)
    m = Machine(flash)
    stop = m.boot()
    results += [
        check("no record: straight to Bluetooth", stop == "svc 0x10", stop),
        check("no record: flash unchanged", m.read(0, FLASH) == flash),
    ]

    active = swapped[APP_HEAD:APP_HEAD + len(app)]
    results.append(check("update slot holds the whole application", bytes(active) == app))

    # The openclimb bootloader on the result: it should swap the update slot
    # into the active slot and start the application.
    m = Machine(bytes(swapped))
    m.watchdog_running = 0
    uicr_before = m.read(0x1000_1000, len(Machine.uicr))
    app_reset = struct.unpack_from("<I", app, 4)[0] & ~1
    # embassy-nrf may program UICR once and reset.
    for _ in range(3):
        stop = m.boot(base=0, until=app_reset)
        if not stop.startswith("reset"):
            break
    uicr_after = m.read(0x1000_1000, len(Machine.uicr))
    changed = [hex(0x1000_1000 + i) for i in range(0, len(uicr_before), 4) if uicr_before[i:i + 4] != uicr_after[i:i + 4]]
    if changed:
        print(f"     (the bootloader programmed UICR words {', '.join(changed)})")
    results += [
        check("openclimb bootloader starts the application", stop == "reached", stop),
        check("application swapped into 0x5000", m.read(0x5000, len(app)) == app),
        check("bootloader made no illegal flash operations", not m.errors, "; ".join(m.errors[:3])),
    ]
    results += restore_test(dump, bytearray(m.read(0, FLASH)))
    sys.exit(0 if all(results) else 1)


def ram_routine():
    """openclimb's .data section (which holds the restore copy routine) and
    the routine's address, from the ELF."""
    import subprocess
    elf = ROOT / "fw" / "target" / "thumbv7em-none-eabihf" / "release" / "openclimb"
    tools = subprocess.run(["nix", "build", "--no-link", "--print-out-paths", "nixpkgs#llvmPackages.bintools"],
                           capture_output=True, text=True, check=True).stdout.strip() + "/bin"
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "data.bin"
        subprocess.run([f"{tools}/objcopy", "-O", "binary", "--only-section=.data", str(elf), str(out)], check=True)
        data = out.read_bytes()
    syms = subprocess.run([f"{tools}/nm", str(elf)], capture_output=True, text=True, check=True).stdout
    addr = next(int(l.split()[0], 16) for l in syms.splitlines()
                if "copy_and_reset" in l and not l.split()[2].startswith("__"))
    return data, addr


def restore_test(dump: bytes, installed: bytearray):
    """From openclimb as installed above back towards Wahoo's firmware."""
    base, wahoo_bl = dump[:0x29000], dump[0x79000:0x7E000]
    program(installed, APP_HEAD, base)
    program(installed, 0x79000, wahoo_bl)
    data, routine = ram_routine()
    m = Machine(bytes(installed))
    m.uc.mem_write(0x2000_0000, data)
    m.uc.reg_write(UC_ARM_REG_SP, 0x2000_F000)
    try:
        m.uc.emu_start(routine | 1, 0xFFFFFFFF, count=100_000_000)
    except UcError as e:
        m.stop = f"{e} at {m.uc.reg_read(UC_ARM_REG_PC):#x}"
    results = [
        check("restore copy ends in a reset", (m.stop or "").startswith("reset"), m.stop),
        check("restore: no illegal flash operations", not m.errors, "; ".join(m.errors[:3])),
        check("restore: MBR and SoftDevice back", m.read(0, 0x29000) == base),
        check("restore: Wahoo's bootloader back", m.read(0x79000, 0x5000) == wahoo_bl),
        check("restore: settings pages erased", m.read(0x7E000, 2 * PAGE) == b"\xff" * 2 * PAGE),
        check("restore: nothing else erased",
              set(m.erased) == set(range(0, 0x29000, PAGE)) | {0x7E000, 0x7F000}, str(len(m.erased))),
    ]

    # Boot the restored chain: the MBR hands over to Wahoo's bootloader,
    # which should find no valid application and start its DFU mode. The
    # untouched dump, with Wahoo's settings intact, should start the
    # application instead.
    results.append(check("stock dump starts Wahoo's application", wahoo_boot(dump) == "application"))
    outcome = wahoo_boot(m.read(0, FLASH))
    results.append(check("restored chain waits in Wahoo's DFU mode", outcome == "dfu", outcome))
    return results


def wahoo_boot(flash: bytes) -> str:
    from unicorn import UC_HOOK_CODE
    restored = Machine(flash)
    outcome = {}

    def mark(name):
        def hook(uc, address, size, _):
            outcome.setdefault("first", name)
            uc.emu_stop()
        return hook
    # Addresses in Wahoo's bootloader (docs/bootstrap.md): its Bluetooth stack
    # setup, which needs a SoftDevice and is skipped; its DFU setup; and the
    # routine that starts the application.
    def skip(uc, address, size, _):
        from unicorn.arm_const import UC_ARM_REG_LR, UC_ARM_REG_R0
        uc.reg_write(UC_ARM_REG_R0, 0)
        uc.reg_write(UC_ARM_REG_PC, uc.reg_read(UC_ARM_REG_LR))
    restored.uc.hook_add(UC_HOOK_CODE, skip, begin=0x79E0C, end=0x79E0D)
    restored.uc.hook_add(UC_HOOK_CODE, mark("dfu"), begin=0x79FA0, end=0x79FA1)
    restored.uc.hook_add(UC_HOOK_CODE, mark("application"), begin=0x79EC0, end=0x79EC1)
    restored.svc_returns_zero = True
    sp, reset = struct.unpack("<II", restored.read(0, 8))
    restored.uc.reg_write(UC_ARM_REG_SP, sp)
    try:
        restored.uc.emu_start(reset, 0xFFFFFFFF, count=20_000_000)
    except UcError as e:
        outcome.setdefault("first", f"{e} at {restored.uc.reg_read(UC_ARM_REG_PC):#x}")
    return outcome.get("first") or f"{restored.stop} at {restored.uc.reg_read(UC_ARM_REG_PC):#x}"


if __name__ == "__main__":
    main()
