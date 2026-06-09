# servo-shot

Headless full-page screenshots of a URL or local HTML file, rendered with the
[Servo](https://servo.org) web engine. Software-rendered (no GPU, no X server),
so it runs cleanly in CI and on servers.

## Build

```sh
cargo build --release
```

## Usage

```sh
# Render a URL to a full-page PNG (auto-grows the viewport to the document size)
servo-shot https://example.com --out example.png

# Render a local HTML file at a specific viewport
servo-shot ./page.html --out page.png --width 1280 --height 800
```

The output format is chosen from the `--out` extension: `.png` `.jpg`/`.jpeg`
`.webp` `.qoi` `.bmp`.

### Selected options

| Flag | Purpose |
|------|---------|
| `--width` / `--height` | Viewport size in physical pixels (default `1280x800`). |
| `--viewport-only` | Capture only the initial viewport instead of the full page. |
| `--fit-content` | Crop tightly to the content's own width/height. |
| `--dpr` | HiDPI / device-pixel-ratio reported to the page. |
| `--ready-capture` | Let Servo decide readiness (no fixed settle delay). |
| `--timings` | Print a per-stage timing breakdown to stderr. |

Run `servo-shot --help` for the full list.

### Daemon mode (`serve`)

`servo-shot serve` keeps the engine resident and reads one JSON render request
per line on stdin, writing one JSON status line per request — amortizing the
engine setup cost across many renders:

```sh
echo '{"target":"https://example.com","out":"a.png"}' | servo-shot serve
```

For parallelism, `--workers N` spawns a pool of N worker processes (each a
separate Servo engine) with a scheduler that distributes requests and respawns
workers as they exit:

```sh
servo-shot serve --workers 8 --max-renders 200 < requests.jsonl > results.jsonl
```

Each worker is a separate, heavyweight engine, so size `--workers` by available
**memory** rather than core count. Pool responses come back in **completion
order, not input order** — add an `"id"` field to each request and it is echoed
back on the matching response. `--max-renders M` recycles a worker after M
renders to bound long-run memory growth.

## License

This project's own source is licensed under the [MIT License](LICENSE).

It uses the Servo web engine ([servo/servo](https://github.com/servo/servo)),
which is licensed under the Mozilla Public License 2.0 (MPL-2.0). Binaries built
from this project link Servo and therefore include MPL-2.0-covered code; when
redistributing them, comply with the MPL-2.0 terms for those components.
