# Host tools: command line and web page

Everything that talks to a KICKR CLIMB from a computer or phone is Rust in
this workspace, shared by the command-line tool and the web page. Only the
Bluetooth layer differs: btleplug on the command line, Web Bluetooth in the
browser.

| Crate | What it is |
|---|---|
| `protocol` | Formats, no I/O: CRCs, the backup file, Wahoo's DFU, the bootstrap and openclimb wire formats. `no_std`. |
| `link` | The conversations and steps (Wahoo's DFU, backup, install, return to Wahoo's firmware, update, control), written against the `Host` and `Conn` traits. |
| `cli` | `openclimb`, the command-line tool: `Host` on btleplug. Run it as `../tools/openclimb <command>`. |
| `web` | The web page's wasm module: `Host` on Web Bluetooth, and the `Climb` object that `../web/js/` calls. |

## Building

This needs [rustup](https://rustup.rs); `rust-toolchain.toml` selects the
toolchain. `build-web.sh` also needs `wasm-bindgen` in the version that
`web/Cargo.toml` pins, and gets it from [Nix](https://nixos.org/download) if
it is not on the PATH.

```sh
../tools/openclimb --help      # builds and runs the command-line tool
./build-web.sh                 # wasm module -> ../web/pkg/
cargo test                     # format tests; some read ../backups and ../firmware if present
```

`../fw/tools/make-image.sh` builds the firmware images into `../web/firmware/`
and runs `build-web.sh`, so `../web` is then complete. Serve it over HTTP
(`python3 -m http.server --directory ../web`) and open it in Chrome or Edge;
Web Bluetooth needs `http://localhost` or HTTPS.

With `?demo` the page talks to a simulated Climb (`../web/js/demo.js`) instead of
Bluetooth, through the same wasm module. `?demo=wahoo`, `setup` and `dfu` start it
in the other firmware states, `&fault=2` with a fault, `&version=0.5.3` with an
older firmware, and `&speed=20` runs it faster. `&remembered` lists the Climb
in Wahoo's update mode under the name "KICKR CLIMB", as a computer does that
remembers it from Wahoo's firmware.

## Publishing the page

`.github/workflows/pages.yml` publishes the page on GitHub Pages when `main`
changes and when a release is published, edited or withdrawn. It builds the wasm module and
runs `../tools/build-site.sh`, which puts the images and notes of the latest
GitHub release next to the page in `firmware/`. The page cannot download them from GitHub
itself, because GitHub does not let other sites read release files (no CORS
header). `firmware/releases.json` lists the version, the images with their
SHA-256, and the notes; `make-image.sh` writes a local one without notes.

Pre-releases are ignored. In the repository's settings, Pages has to use
"GitHub Actions" as its source. Before the first release is published the
workflow skips the deployment, since the page would have no firmware to offer.
How to release: `../fw/README.md`.

## Design

`../web/design.html` shows the page's design system: the tokens and components in
`../web/style.css` and when to use which.

`web/Cargo.toml` pins `wasm-bindgen` to the version of `wasm-bindgen-cli` in
nixpkgs, which `build-web.sh` runs; the two must match.

## Notes

- A browser may only ask the user to pick a device right after a click, so
  each step in `link::steps` starts with the device it needs, and the page has
  one button per step. The page's first button accepts a Climb in any state and
  continues from there. The command line runs the steps in a row.
- macOS remembers service lists by address. If a Climb shows an old list after
  switching firmware (the tools say so), turn Bluetooth off and on.
- `--test-drop-after-writes 300,700` (hidden) makes the command-line tool drop
  the connection after those counts of acknowledged writes, to test that an
  install recovers from lost connections.
