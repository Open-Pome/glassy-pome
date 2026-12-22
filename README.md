# Glassy Pome

A fork of [rust-glass](https://github.com/MasterKPG/rust-glass): a Liquid Glass style GPU UI framework in Rust, built on wgpu, winit and cosmic-text.

Glassy Pome keeps the immediate-mode API and adds first-class targets beyond the desktop:

- **Desktop** — X11, Wayland, Windows and macOS through winit. `Options { kiosk: true, .. }` gives a borderless fullscreen surface for kiosks and signage.
- **Linux distros** — the normal desktop backend plus an optional direct **DRM/KMS + evdev** backend (`drm` feature) that draws without X11, Wayland or a desktop environment. It embeds Liberation fonts and falls back to software rendering when there is no GPU.
- **Websites** — compiles to **WebAssembly** (`wasm32-unknown-unknown`) using WebGPU, with an async host, browser clipboard, full-viewport canvas and embedded fonts.

## Quick start (desktop)

```toml
[dependencies]
glassy-pome = "0.4"
```

```rust
use glassy_pome::prelude::*;

struct Hello { volume: f32, kiosk: bool }

impl App for Hello {
    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        let screen = ctx.screen;
        ctx.background().gradient(screen.expand(64.0), 0.0, Color::INDIGO, Color::ORANGE, vec2(0.5, 0.5));
        let panel = Rect::from_center_size(screen.center(), vec2(360.0, 220.0));
        Panel::new("main", panel).padding(22.0).show(ctx, |ui| {
            ui.heading("Hello");
            ui.slider(&mut self.volume, 0.0..=1.0);
            ui.toggle(&mut self.kiosk, "Wi-Fi");
        });
    }
}

fn main() -> Result<(), String> {
    let options = Options { title: "Hello".into(), size: (640.0, 420.0), ..Default::default() };
    glassy_pome::run(options, Hello { volume: 0.3, kiosk: true })
}
```

Run the bundled showcase with `cargo run --release -p showcase`. For debug builds, set `[profile.dev.package."*"] opt-level = 3` so font shaping is fast. The full API guide is rendered as rustdoc (`cargo doc --open`) and lives in [GUIDE.md](GUIDE.md).

## Linux distros

Build requirements are Rust 1.90+ and a C compiler for the optional DRM backend. On Debian/Ubuntu the desktop backend needs the usual X11/Wayland development packages (`libx11-dev`, `libxkbcommon-dev`, `libwayland-dev`, `libfontconfig1-dev`); Fedora and Arch equivalents work the same way.

### With a compositor (recommended for general use)

Any X11 or Wayland session works. For a kiosk without a full desktop, run under a minimal compositor such as `cage`:

```bash
cage -- glassy-pome-app
```

Set `Options { kiosk: true, .. }` to request borderless fullscreen. This path supports HiDPI, multiple monitors and hardware scanout through the compositor.

### Direct DRM/KMS (no X11 or Wayland)

Enable the `drm` feature:

```toml
[dependencies]
glassy-pome = { version = "0.4", default-features = false, features = ["desktop", "drm"] }
```

At runtime the user needs access to the DRM card and input devices (`video` and `input` groups). The backend picks the first connected connector, its preferred mode, renders offscreen with wgpu and presents through a KMS dumb buffer, with evdev keyboard, relative/absolute pointer and scroll input plus a software cursor. `Options::size`, `Options::title` and `kiosk` are ignored here; the display mode comes from the connector. It requires that no other compositor holds DRM master on that seat, and works on a VT as root or with the `video`/`input` group permissions.

A minimal systemd unit is in [examples/linux-kiosk/glassy-pome.service](examples/linux-kiosk/glassy-pome.service). Adjust `ExecStart` and the user. Direct DRM is intended for appliance-style kiosks; use `cage` if you need multi-monitor, fractional scaling or the lowest-latency scanout.

### No GPU

On desktop and DRM, wgpu is created with all native backends and retries with `force_fallback_adapter: true`, so Mesa's `lavapipe`/`llvmpipe` software Vulkan or GL works. Install `mesa-vulkan-drivers` (Debian/Ubuntu) or the equivalent `mesa` package. Software rendering is slower but keeps VMs, CI and minimal distro images working.

## Websites (WebAssembly)

Two browser demos are included:

- **`examples/showcase-web`** — the full showcase from `examples/showcase` (all eleven pages, generated wallpapers and covers, player, menus, windows, material lab) compiled for the browser through the shared `showcase` library.
- **`examples/web`** — a minimal panel, slider and toggle demo.

```bash
rustup target add wasm32-unknown-unknown
./examples/showcase-web/build.sh
python3 -m http.server -d examples/showcase-web 8080

# Or the small demo on another port:
./examples/web/build.sh
python3 -m http.server -d examples/web 8081
```

Open `http://localhost:8080` (or `:8081`) in a browser with WebGPU enabled. Each `build.sh` runs:

```bash
cargo build --target wasm32-unknown-unknown --release -p showcase-web
wasm-bindgen --target web --no-typescript --out-dir examples/showcase-web/pkg \
  target/wasm32-unknown-unknown/release/showcase_web.wasm
```

The showcase uses a single thread for generated wallpapers and smaller images on the web so the first frame does not block as long. File drops from the OS are desktop-only; everything else is interactive with mouse, touch and keyboard.

Install `wasm-bindgen-cli` at the version resolved in `Cargo.lock` (`cargo install wasm-bindgen-cli --version <version>`). In a browser, `run` starts asynchronously: it attaches the winit event loop through `spawn_app`, fills the viewport with a `100vw`/`100vh` canvas and logs startup errors to the browser console. `Options::kiosk` is ignored; the page controls the canvas size. Clipboard uses `navigator.clipboard`, and links open with `window.open`. The `headless` module and AccessKit integration are desktop-only; embed fonts are always used on the web.

## Features

| Feature | Default | What it does |
| --- | --- | --- |
| `desktop` | yes | winit window host, AccessKit, desktop clipboard |
| `drm` | no | Linux-only direct DRM/KMS + evdev backend; enables `embedded-font` |
| `embedded-font` | no | Embeds Liberation Sans/Mono fonts from `assets/fonts` |

On `wasm32-*` targets the desktop dependencies are not built; `wasm-bindgen`, `js-sys`, `web-sys` and `web-time` are used instead. The DRM dependencies (`drm`, `evdev`, `libc`) are optional and Linux-only.

## License

MIT OR Apache-2.0, matching upstream rust-glass. Embedded Liberation fonts are under the SIL Open Font License; see `assets/fonts/LICENSE-Liberation.txt`.
