//! The glassy-pome showcase, shared by the desktop binary and the web demo.

pub mod art;
pub mod pages;

use glassy_pome::prelude::*;

pub use pages::Page;

/// Width of the sidebar, in points.
const SIDEBAR_WIDTH: f32 = 232.0;
/// Gap between the window edge, the sidebar and the page.
const MARGIN: f32 = 14.0;

/// Light, dark, or following the wallpaper.
#[derive(Clone, Copy, PartialEq)]
enum Appearance {
    Auto,
    Light,
    Dark,
}

pub struct Showcase {
    pub page: Page,
    /// Index into [`art::WALLPAPERS`], or `art::WALLPAPERS.len()` for an
    /// image dropped on the window.
    pub wallpaper: usize,
    wallpaper_shown: Option<usize>,
    wallpaper_image: Option<ImageId>,
    wallpaper_aspect: f32,
    dropped_image: Option<(Vec<u8>, u32, u32)>,
    pub appearance: usize,
    pub covers: Vec<ImageId>,
    pub pages: pages::State,
}

impl Showcase {
    pub fn new() -> Self {
        Self {
            page: Page::Player,
            wallpaper: 0,
            wallpaper_shown: None,
            wallpaper_image: None,
            wallpaper_aspect: 1.5,
            dropped_image: None,
            appearance: 0,
            covers: Vec::new(),
            pages: pages::State::default(),
        }
    }

    fn appearance(&self) -> Appearance {
        [Appearance::Auto, Appearance::Light, Appearance::Dark][self.appearance.min(2)]
    }

    /// Draws the wallpaper behind everything, covering the window.
    fn wallpaper(&mut self, ctx: &mut Context) {
        let new_image = if let Some((pixels, width, height)) = self.dropped_image.take() {
            self.wallpaper = art::WALLPAPERS.len();
            Some((pixels, width, height))
        } else if self.wallpaper_shown != Some(self.wallpaper) && self.wallpaper < art::WALLPAPERS.len() {
            let (width, height) = if cfg!(target_family = "wasm") { (1200, 800) } else { (1800, 1200) };
            Some((art::WALLPAPERS[self.wallpaper].render(width, height), width, height))
        } else {
            None
        };
        if let Some((pixels, width, height)) = new_image {
            if let Some(old) = self.wallpaper_image.take() {
                ctx.remove_image(old);
            }
            self.wallpaper_image = Some(ctx.add_image(width, height, pixels));
            self.wallpaper_aspect = width as f32 / height as f32;
            self.wallpaper_shown = Some(self.wallpaper);
        }

        let wallpaper_is_dark = art::WALLPAPERS.get(self.wallpaper).is_some_and(|w| w.dark);
        ctx.theme.dark = match self.appearance() {
            Appearance::Auto => wallpaper_is_dark,
            Appearance::Light => false,
            Appearance::Dark => true,
        };

        let Some(image) = self.wallpaper_image else { return };
        // Cover the window and keep the proportions of the image.
        let size = ctx.screen.size();
        let aspect = size.x / size.y.max(1.0);
        let (u, v) = if aspect > self.wallpaper_aspect {
            (1.0, self.wallpaper_aspect / aspect)
        } else {
            (aspect / self.wallpaper_aspect, 1.0)
        };
        let uv = Rect::from_center_size(vec2(0.5, 0.5), vec2(u, v));
        // The scene is slightly larger than the window, so glass at the edge
        // has something to bend. Stretch the image into that border too.
        let border = vec2(64.0, 64.0);
        let rect = Rect { min: ctx.screen.min, max: ctx.screen.max + border };
        let grow = vec2(uv.width() * border.x / size.x.max(1.0), uv.height() * border.y / size.y.max(1.0));
        let uv = Rect { min: uv.min, max: uv.max + grow };
        ctx.background().image(rect, 0.0, image, uv, Color::WHITE);
    }

    fn sidebar(&mut self, ctx: &mut Context, rect: Rect) {
        Panel::new("sidebar", rect).corner(26.0).padding(12.0).show(ctx, |ui| {
            ui.padded(vec2(8.0, 4.0), |ui| ui.subheading("glassy-pome"));
            // Short windows get a compact footer, then a scrolling page list
            // when even that does not fit.
            let compact = ui.available_height() < 600.0;
            let footer_height = if compact { 112.0 } else { 190.0 };
            let nav_height = (ui.available_height() - footer_height).max(0.0);
            let mut index = self.page as usize;
            let changed = ScrollArea::new()
                .id("sidebar nav")
                .height(nav_height)
                .fade(8.0, 8.0)
                .show(ui, |ui| nav_list(ui, &mut index, &Page::NAVIGATION));
            if changed {
                self.page = Page::ALL[index];
            }
            let footer =
                Rect { min: vec2(ui.max_rect.min.x, ui.max_rect.max.y - footer_height), max: ui.max_rect.max };
            ui.in_rect("footer", footer, |ui| {
                ui.spacing = if compact { 4.0 } else { 6.0 };
                ui.separator();
                if !compact {
                    ui.caption("Glass: clear to tinted");
                }
                let mut tint = ui.ctx.theme.glass_tint;
                let changed = if compact {
                    ui.horizontal(|ui| {
                        ui.caption("Glass");
                        let width = ui.available_width();
                        ui.add(Slider::new(&mut tint, 0.0..=1.0).width(width)).changed()
                    })
                } else {
                    ui.slider(&mut tint, 0.0..=1.0).changed()
                };
                if changed {
                    ui.ctx.theme.glass_tint = tint;
                }
                if !compact {
                    ui.caption("Appearance");
                }
                let width = ui.available_width();
                ui.add(Segmented::new(&mut self.appearance, &["Auto", "Light", "Dark"]).width(width));
                if !compact {
                    ui.caption("Wallpaper");
                }
                let mut names: Vec<&str> = art::WALLPAPERS.iter().map(|w| w.name).collect();
                if self.wallpaper == art::WALLPAPERS.len() {
                    names.push("Dropped image");
                }
                ComboBox::new(&mut self.wallpaper, &names).width(width).show(ui);
            });
        });
    }
}

impl App for Showcase {
    fn setup(&mut self, ctx: &mut Context) {
        self.covers = (0..12).map(|i| ctx.add_image(280, 280, art::cover(i, 280))).collect();
    }

    fn update(&mut self, ctx: &mut Context, info: &FrameInfo) {
        self.wallpaper(ctx);
        let screen = ctx.screen;
        let sidebar =
            Rect { min: vec2(MARGIN, MARGIN), max: vec2(MARGIN + SIDEBAR_WIDTH, screen.max.y - MARGIN) };
        let page = Rect { min: vec2(sidebar.max.x + MARGIN, 0.0), max: screen.max };
        pages::show(self, ctx, info, page);
        self.sidebar(ctx, sidebar);
    }

    #[cfg(not(target_family = "wasm"))]
    fn file_dropped(&mut self, ctx: &mut Context, path: &std::path::Path) {
        match image::open(path) {
            Ok(image) => {
                let image = image.resize(2400, 2400, image::imageops::FilterType::Triangle).to_rgba8();
                let (width, height) = image.dimensions();
                self.dropped_image = Some((image.into_raw(), width, height));
            }
            Err(e) => ctx.toast(Some(Icon::Warning), format!("Cannot open image: {e}")),
        }
        ctx.request_repaint();
    }
}

