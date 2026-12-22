//! A small Glassy Pome website example that compiles for WebAssembly.

use glassy_pome::prelude::*;

struct Site {
    volume: f32,
    wifi: bool,
}

impl App for Site {
    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        let screen = ctx.screen;
        ctx.background().gradient(screen.expand(64.0), 0.0, Color::INDIGO, Color::ORANGE, vec2(0.5, 0.5));

        let size = vec2(
            (screen.width() - 32.0).clamp(1.0, 380.0),
            (screen.height() - 32.0).clamp(1.0, 240.0),
        );
        let panel = Rect::from_center_size(screen.center(), size);
        Panel::new("main", panel).padding(22.0).show(ctx, |ui| {
            ui.heading("Glassy Pome");
            ui.slider(&mut self.volume, 0.0..=1.0);
            ui.toggle(&mut self.wifi, "Wi-Fi");
            if ui.prominent_button("Reset").clicked() {
                self.volume = 0.5;
            }
        });
    }
}

/// Entry point called by JavaScript when the wasm module starts.
#[cfg_attr(target_family = "wasm", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    let options = Options { title: "Glassy Pome".into(), ..Options::default() };
    if let Err(e) = glassy_pome::run(options, Site { volume: 0.3, wifi: true }) {
        log::error!("glassy-pome failed to start: {e}");
    }
}
