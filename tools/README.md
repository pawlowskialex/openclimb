# Tools

| Tool | What it does |
|---|---|
| `openclimb` | The command-line tool: installs openclimb, goes back to Wahoo's firmware, updates and controls a Climb. It builds [`../host/cli`](../host/README.md) on first use. `tools/openclimb --help` lists the commands |
| `build-site.sh` | Assembles the web page for GitHub Pages with the firmware of the latest release ([`../host/README.md`](../host/README.md)) |
| `ftms_app.py` | Acts as a riding app: connects to an FTMS device and sends grades. For testing openclimb without a riding app |
| `climb_lab.py` | Motor experiments on a Climb running openclimb, through the firmware's tuning aids ([`../docs/ble-control.md`](../docs/ble-control.md)). Needs a firmware built with `--features lab` ([`../fw/README.md`](../fw/README.md)); released images do not have the tuning aids. Writes its traces to `experiments/`, which git ignores |

The Python tools run with [uv](https://docs.astral.sh/uv/); each one's first
lines give the command, for example:

```sh
uv run --with bleak python -I tools/ftms_app.py openclimb 3 0
```

`climb_lab.py` moves the mast, and some of its experiments provoke faults to
test the firmware's protections. Run it with no bike on the Climb.

Scripts for a Climb that still runs Wahoo's firmware are in
[`../stock/`](../stock/).
