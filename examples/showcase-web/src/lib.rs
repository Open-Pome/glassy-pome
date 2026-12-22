//! The full glassy-pome showcase, compiled for the browser.

use glassy_pome::prelude::*;
use showcase::Showcase;

/// Entry point called by JavaScript when the wasm module starts.
#[cfg_attr(target_family = "wasm", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    let options = Options {
        title: "Glassy Pome showcase".into(),
        size: (1180.0, 800.0),
        ..Options::default()
    };
    if let Err(e) = glassy_pome::run(options, Showcase::new()) {
        log::error!("glassy-pome failed to start: {e}");
    }
}
