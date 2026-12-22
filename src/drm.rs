//! Direct Linux DRM/KMS output and evdev input for distro shells.
//!
//! This backend does not need X11, Wayland or a display server. It modesets a
//! connector, renders through the same wgpu renderer as the desktop host,
//! copies the frame into a dumb KMS framebuffer and reads keyboards, mice and
//! touchscreens from `/dev/input`. It falls back to a software adapter
//! (lavapipe or llvmpipe) when no hardware adapter can be created.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drm::buffer::{Buffer as _, DrmFourcc};
use drm::control::dumbbuffer::DumbBuffer;
use drm::control::{ClipRect, Device as ControlDevice, ModeTypeFlags, connector, crtc, framebuffer};
use evdev::{AbsoluteAxisCode, EventType, KeyCode, RelativeAxisCode};

use crate::app::{App, FrameInfo, FrameTimes, Options, run_ui};
use crate::context::{Context, HostCommand, Waker};
use crate::geometry::{Vec2, vec2};
use crate::gpu::{Gpu, Renderer};
use crate::input::{Event, Key, Modifiers};

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

struct Output {
    card: Card,
    crtc: crtc::Handle,
    connector: connector::Handle,
    fb: framebuffer::Handle,
    buffer: DumbBuffer,
    width: u32,
    height: u32,
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.card.set_crtc(self.crtc, None, (0, 0), &[], None);
        let _ = self.card.destroy_framebuffer(self.fb);
        let _ = self.card.destroy_dumb_buffer(self.buffer);
    }
}

fn open_card() -> Result<Card, String> {
    let candidates: Vec<PathBuf> = match std::env::var_os("GLASSY_POME_DRM_DEVICE") {
        Some(p) => vec![PathBuf::from(p)],
        None => (0..10).map(|i| PathBuf::from(format!("/dev/dri/card{i}"))).collect(),
    };
    let mut last = String::new();
    for path in candidates {
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => return Ok(Card(file)),
            Err(e) => last = format!("{}: {e}", path.display()),
        }
    }
    Err(format!("cannot open a DRM device ({last})"))
}

fn open_output() -> Result<Output, String> {
    let card = open_card()?;
    let res = card.resource_handles().map_err(|e| format!("DRM resources: {e}"))?;
    for &connector_handle in res.connectors() {
        let Ok(info) = card.get_connector(connector_handle, true) else { continue };
        if info.state() != connector::State::Connected {
            continue;
        }
        let mode = info
            .modes()
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| info.modes().first())
            .copied();
        let Some(mode) = mode else { continue };
        let Some(&crtc_handle) = res.crtcs().first() else {
            return Err("the DRM device has no CRTC".into());
        };
        let mut crtc = crtc_handle;
        for &encoder_handle in info.encoders() {
            if let Ok(enc) = card.get_encoder(encoder_handle) {
                let possible = res.filter_crtcs(enc.possible_crtcs());
                if let Some(&c) = possible.first() {
                    crtc = c;
                    break;
                }
            }
        }
        let (width, height) = mode.size();
        let (width, height) = (width as u32, height as u32);
        let mut buffer = card
            .create_dumb_buffer((width, height), DrmFourcc::Xrgb8888, 32)
            .map_err(|e| format!("cannot create a KMS dumb buffer: {e}"))?;
        {
            let mut map = card
                .map_dumb_buffer(&mut buffer)
                .map_err(|e| format!("cannot map the KMS dumb buffer: {e}"))?;
            map.fill(0);
        }
        let fb = card
            .add_framebuffer(&buffer, 24, 32)
            .map_err(|e| format!("cannot create a KMS framebuffer: {e}"))?;
        card.set_crtc(crtc, Some(fb), (0, 0), &[connector_handle], Some(mode))
            .map_err(|e| format!("cannot modeset {}x{}: {e}", width, height))?;
        return Ok(Output { card, crtc, connector: connector_handle, fb, buffer, width, height });
    }
    Err("no connected DRM connector with a usable mode".into())
}

struct Offscreen {
    gpu: Gpu,
    renderer: Renderer,
    target: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    row: usize,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Offscreen {
    fn new(width: u32, height: u32, low_power: bool) -> Result<Self, String> {
        let gpu = Gpu::new(Gpu::instance(), None, low_power)?;
        let renderer = Renderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glassy-pome-drm"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) as usize;
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glassy-pome-drm-readback"),
            size: (row * height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            gpu,
            renderer,
            target,
            view,
            readback,
            row,
            width,
            height,
            rgba: Vec::with_capacity((width * height * 4) as usize),
        })
    }

    fn render(&mut self, ctx: &Context) {
        self.renderer.render(&ctx.paint.data, &self.view, self.width, self.height);
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.row as u32),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        self.readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        self.rgba.clear();
        if let Ok(view) = self.readback.slice(..).get_mapped_range() {
            for y in 0..self.height as usize {
                let a = y * self.row;
                let b = a + (self.width * 4) as usize;
                self.rgba.extend_from_slice(&view[a..b]);
            }
        }
        self.readback.unmap();
    }
}

struct InputState {
    devices: Vec<evdev::Device>,
    pos: Vec2,
    modifiers: Modifiers,
    shift: bool,
    ctrl: bool,
    alt: bool,
    meta: bool,
}

impl InputState {
    fn open(width: f32, height: f32) -> Self {
        let mut devices = Vec::new();
        for (path, device) in evdev::enumerate() {
            let keys = device.supported_keys();
            let rel = device.supported_relative_axes();
            let abs = device.supported_absolute_axes();
            let useful = keys.is_some_and(|k| {
                k.contains(KeyCode::KEY_A)
                    || k.contains(KeyCode::KEY_ENTER)
                    || k.contains(KeyCode::BTN_LEFT)
            }) || rel.is_some_and(|r| r.contains(RelativeAxisCode::REL_X))
                || abs.is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_X));
            if !useful {
                continue;
            }
            let mut device = device;
            if device.set_nonblocking(true).is_err() {
                log::warn!("cannot make {} non-blocking", path.display());
                continue;
            }
            let _ = device.grab();
            devices.push(device);
        }
        if devices.is_empty() {
            log::warn!("no usable /dev/input devices found");
        }
        Self {
            devices,
            pos: vec2(width / 2.0, height / 2.0),
            modifiers: Modifiers::default(),
            shift: false,
            ctrl: false,
            alt: false,
            meta: false,
        }
    }

    fn poll_fds(&self, waker: &OwnedFd) -> Vec<libc::pollfd> {
        let mut fds = Vec::with_capacity(self.devices.len() + 1);
        fds.push(libc::pollfd { fd: waker.as_raw_fd(), events: libc::POLLIN, revents: 0 });
        for d in &self.devices {
            fds.push(libc::pollfd { fd: d.as_raw_fd(), events: libc::POLLIN, revents: 0 });
        }
        fds
    }

    fn read(&mut self, screen: Vec2, out: &mut Vec<Event>) {
        let mut movement = (0.0, 0.0);
        let mut moved = false;
        let mut devices = std::mem::take(&mut self.devices);
        for device in &mut devices {
            loop {
                let batch = match device.fetch_events() {
                    Ok(events) => events,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(libc::EAGAIN) =>
                    {
                        break;
                    }
                    Err(e) => {
                        log::debug!("input read failed: {e}");
                        break;
                    }
                };
                let mut any = false;
                for ev in batch {
                    any = true;
                    match ev.event_type() {
                        EventType::KEY => {
                            let code = KeyCode(ev.code());
                            let value = ev.value();
                            self.key(code, value, &mut movement, out);
                        }
                        EventType::RELATIVE => {
                            let code = RelativeAxisCode(ev.code());
                            let value = ev.value() as f32;
                            match code {
                                RelativeAxisCode::REL_X => {
                                    movement.0 += value;
                                    moved = true;
                                }
                                RelativeAxisCode::REL_Y => {
                                    movement.1 += value;
                                    moved = true;
                                }
                                RelativeAxisCode::REL_WHEEL => {
                                    out.push(Event::Scroll(vec2(0.0, -value * 56.0)));
                                }
                                RelativeAxisCode::REL_HWHEEL => {
                                    out.push(Event::Scroll(vec2(value * 56.0, 0.0)));
                                }
                                _ => {}
                            }
                        }
                        EventType::ABSOLUTE => {
                            if ev.code() == AbsoluteAxisCode::ABS_X.0 {
                                self.pos.x = ev.value() as f32;
                                moved = true;
                            } else if ev.code() == AbsoluteAxisCode::ABS_Y.0 {
                                self.pos.y = ev.value() as f32;
                                moved = true;
                            }
                        }
                        _ => {}
                    }
                }
                if !any {
                    break;
                }
            }
        }
        self.devices = devices;
        if moved {
            self.pos = vec2(
                (self.pos.x + movement.0).clamp(0.0, screen.x.max(0.0)),
                (self.pos.y + movement.1).clamp(0.0, screen.y.max(0.0)),
            );
            out.push(Event::PointerMoved(self.pos));
        }
    }

    fn key(&mut self, code: KeyCode, value: i32, movement: &mut (f32, f32), out: &mut Vec<Event>) {
        let down = value == 1;
        let up = value == 0;
        if value == 2 {
            return;
        }
        let modifiers_changed = match code {
            KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => {
                self.shift = down;
                true
            }
            KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => {
                self.ctrl = down;
                true
            }
            KeyCode::KEY_LEFTALT | KeyCode::KEY_RIGHTALT => {
                self.alt = down;
                true
            }
            KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => {
                self.meta = down;
                true
            }
            _ => false,
        };
        if modifiers_changed {
            self.modifiers = Modifiers {
                shift: self.shift,
                ctrl: self.ctrl,
                alt: self.alt,
                command: self.ctrl,
            };
            out.push(Event::Modifiers(self.modifiers));
            return;
        }
        if code == KeyCode::BTN_LEFT {
            if down {
                out.push(Event::PointerDown);
            } else if up {
                out.push(Event::PointerUp);
            }
            return;
        }
        if code == KeyCode::BTN_RIGHT {
            if down {
                out.push(Event::SecondaryDown);
            }
            return;
        }
        if code == KeyCode::BTN_MIDDLE || code == KeyCode::BTN_TOUCH {
            if down {
                out.push(Event::PointerDown);
            } else if up {
                out.push(Event::PointerUp);
            }
            return;
        }
        let _ = movement;
        if let Some(k) = named_key(code)
            && down
        {
            out.push(Event::Key(k));
            if !self.ctrl
                && !self.alt
                && !self.meta
                && let Some(ch) = text_for(code, self.shift)
            {
                out.push(Event::Text(ch.to_string()));
            }
        }
    }
}

fn named_key(code: KeyCode) -> Option<Key> {
    Some(match code {
        KeyCode::KEY_ENTER | KeyCode::KEY_KPENTER => Key::Enter,
        KeyCode::KEY_ESC => Key::Escape,
        KeyCode::KEY_TAB => Key::Tab,
        KeyCode::KEY_SPACE => Key::Space,
        KeyCode::KEY_BACKSPACE => Key::Backspace,
        KeyCode::KEY_DELETE => Key::Delete,
        KeyCode::KEY_LEFT => Key::Left,
        KeyCode::KEY_RIGHT => Key::Right,
        KeyCode::KEY_UP => Key::Up,
        KeyCode::KEY_DOWN => Key::Down,
        KeyCode::KEY_HOME => Key::Home,
        KeyCode::KEY_END => Key::End,
        KeyCode::KEY_PAGEUP => Key::PageUp,
        KeyCode::KEY_PAGEDOWN => Key::PageDown,
        c => {
            let ch = text_for(c, false)?;
            Key::Char(ch.to_ascii_lowercase())
        }
    })
}

/// US layout text for evdev key codes.
fn text_for(code: KeyCode, shift: bool) -> Option<char> {
    let lower = match code {
        KeyCode::KEY_A => 'a',
        KeyCode::KEY_B => 'b',
        KeyCode::KEY_C => 'c',
        KeyCode::KEY_D => 'd',
        KeyCode::KEY_E => 'e',
        KeyCode::KEY_F => 'f',
        KeyCode::KEY_G => 'g',
        KeyCode::KEY_H => 'h',
        KeyCode::KEY_I => 'i',
        KeyCode::KEY_J => 'j',
        KeyCode::KEY_K => 'k',
        KeyCode::KEY_L => 'l',
        KeyCode::KEY_M => 'm',
        KeyCode::KEY_N => 'n',
        KeyCode::KEY_O => 'o',
        KeyCode::KEY_P => 'p',
        KeyCode::KEY_Q => 'q',
        KeyCode::KEY_R => 'r',
        KeyCode::KEY_S => 's',
        KeyCode::KEY_T => 't',
        KeyCode::KEY_U => 'u',
        KeyCode::KEY_V => 'v',
        KeyCode::KEY_W => 'w',
        KeyCode::KEY_X => 'x',
        KeyCode::KEY_Y => 'y',
        KeyCode::KEY_Z => 'z',
        KeyCode::KEY_1 => if shift { '!' } else { '1' },
        KeyCode::KEY_2 => if shift { '@' } else { '2' },
        KeyCode::KEY_3 => if shift { '#' } else { '3' },
        KeyCode::KEY_4 => if shift { '$' } else { '4' },
        KeyCode::KEY_5 => if shift { '%' } else { '5' },
        KeyCode::KEY_6 => if shift { '^' } else { '6' },
        KeyCode::KEY_7 => if shift { '&' } else { '7' },
        KeyCode::KEY_8 => if shift { '*' } else { '8' },
        KeyCode::KEY_9 => if shift { '(' } else { '9' },
        KeyCode::KEY_0 => if shift { ')' } else { '0' },
        KeyCode::KEY_SPACE => ' ',
        KeyCode::KEY_MINUS => if shift { '_' } else { '-' },
        KeyCode::KEY_EQUAL => if shift { '+' } else { '=' },
        KeyCode::KEY_LEFTBRACE => if shift { '{' } else { '[' },
        KeyCode::KEY_RIGHTBRACE => if shift { '}' } else { ']' },
        KeyCode::KEY_SEMICOLON => if shift { ':' } else { ';' },
        KeyCode::KEY_APOSTROPHE => if shift { '"' } else { '\'' },
        KeyCode::KEY_GRAVE => if shift { '~' } else { '`' },
        KeyCode::KEY_BACKSLASH => if shift { '|' } else { '\\' },
        KeyCode::KEY_COMMA => if shift { '<' } else { ',' },
        KeyCode::KEY_DOT => if shift { '>' } else { '.' },
        KeyCode::KEY_SLASH => if shift { '?' } else { '/' },
        _ => return None,
    };
    Some(if shift && lower.is_ascii_alphabetic() { lower.to_ascii_uppercase() } else { lower })
}

const CURSOR: [&str; 19] = [
    "X.........",
    "XX........",
    "X.X.......",
    "X..X......",
    "X...X.....",
    "X....X....",
    "X.....X...",
    "X......X..",
    "X.......X.",
    "X........X",
    "X.....XXXX",
    "X..X.X....",
    "X.X..X....",
    "XX...X....",
    "X.....X...",
    "......X...",
    "......X...",
    ".......X..",
    ".......X..",
];

fn draw_cursor(map: &mut [u8], pitch: usize, width: u32, height: u32, pos: Vec2) {
    const CW: i32 = 10;
    const CH: i32 = 19;
    let ox = pos.x.round() as i32;
    let oy = pos.y.round() as i32;
    for y in 0..CH {
        for x in 0..CW {
            let px = ox + x;
            let py = oy + y;
            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                continue;
            }
            let inside = |xx: i32, yy: i32| {
                xx >= 0 && yy >= 0 && xx < CW && yy < CH && CURSOR[yy as usize].as_bytes()[xx as usize] == b'X'
            };
            let fill = inside(x, y);
            let outline = !fill
                && (inside(x - 1, y)
                    || inside(x + 1, y)
                    || inside(x, y - 1)
                    || inside(x, y + 1)
                    || inside(x - 1, y - 1)
                    || inside(x + 1, y - 1)
                    || inside(x - 1, y + 1)
                    || inside(x + 1, y + 1));
            if !fill && !outline {
                continue;
            }
            let i = py as usize * pitch + px as usize * 4;
            if i + 3 >= map.len() {
                continue;
            }
            let (b, g, r) = if fill { (255, 255, 255) } else { (0, 0, 0) };
            map[i] = b;
            map[i + 1] = g;
            map[i + 2] = r;
            map[i + 3] = 0;
        }
    }
}

fn present(output: &mut Output, offscreen: &Offscreen, cursor: Vec2) -> Result<(), String> {
    let pitch = output.buffer.pitch() as usize;
    let out_h = output.height as usize;
    let out_w = output.width;
    let out_h_u32 = output.height;
    let mut map = output
        .card
        .map_dumb_buffer(&mut output.buffer)
        .map_err(|e| format!("cannot map the KMS buffer: {e}"))?;
    let width = offscreen.width as usize;
    let height = offscreen.height as usize;
    for y in 0..height.min(out_h) {
        let src = &offscreen.rgba[y * width * 4..(y + 1) * width * 4];
        let dst = &mut map[y * pitch..y * pitch + width * 4];
        for (s, d) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }
    draw_cursor(&mut map, pitch, out_w, out_h_u32, cursor);
    drop(map);
    let clip = ClipRect::new(0, 0, output.width as u16, output.height as u16);
    if let Err(e) = output.card.dirty_framebuffer(output.fb, &[clip]) {
        log::debug!("dirty_framebuffer: {e}");
    }
    Ok(())
}

fn make_waker() -> io::Result<(Arc<OwnedFd>, Waker)> {
    let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = Arc::new(unsafe { OwnedFd::from_raw_fd(raw) });
    let w = fd.clone();
    let waker = Waker(Arc::new(move || {
        let one: u64 = 1;
        unsafe {
            libc::write(w.as_raw_fd(), (&one as *const u64).cast(), 8);
        }
    }));
    Ok((fd, waker))
}

fn drain_waker(fd: &OwnedFd) {
    let mut buf = [0u8; 8];
    unsafe {
        libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), 8);
    }
}

/// Runs `app` on the first connected DRM connector, without X11 or Wayland.
///
/// Requires the `drm` feature and access to `/dev/dri/card*` and
/// `/dev/input/event*` (usually root, or a seat with those devices). Set
/// `GLASSY_POME_DRM_DEVICE` to choose a device other than `/dev/dri/card0`.
///
/// # Errors
///
/// Returns an error when the DRM output, input devices, GPU adapter or KMS
/// framebuffer cannot be set up.
pub fn run(options: Options, mut app: impl App + 'static) -> Result<(), String> {
    let mut output = open_output()?;
    let width = output.width;
    let height = output.height;
    let mut offscreen = Offscreen::new(width, height, options.low_power)?;
    log::info!(
        "glassy-pome DRM {}x{} on {:?} ({})",
        width,
        height,
        output.connector,
        offscreen.gpu.describe()
    );
    let screen = vec2(width as f32, height as f32);
    let mut ctx = Context::new();
    let (waker_fd, waker) = make_waker().map_err(|e| format!("eventfd: {e}"))?;
    ctx.set_waker(waker);
    app.setup(&mut ctx);
    let mut input = InputState::open(screen.x, screen.y);
    let start = Instant::now();
    let mut info = FrameInfo::default();
    let mut events: Vec<Event> = Vec::new();
    let mut redraw = true;
    let mut last_frame = Instant::now();
    let frame_budget = Duration::from_micros(16_667);

    loop {
        if redraw {
            redraw = false;
            let time = start.elapsed().as_secs_f64();
            let pending = std::mem::take(&mut events);
            let t0 = Instant::now();
            run_ui(&mut ctx, &mut app, &info, screen, 1.0, time, &pending);
            let ui_ms = t0.elapsed().as_secs_f32() * 1000.0;
            for u in ctx.uploads.drain(..) {
                offscreen.renderer.add_image(u.w, u.h, &u.rgba);
            }
            for id in ctx.removed_images.drain(..) {
                offscreen.renderer.remove_image(id);
            }
            offscreen.renderer.upload_atlas(&mut ctx.text);
            let t1 = Instant::now();
            offscreen.render(&ctx);
            let encode_ms = t1.elapsed().as_secs_f32() * 1000.0;
            let _ = offscreen.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            let stats = offscreen.renderer.poll_stats();
            ctx.apply_stats(stats);
            info.gpu = offscreen.renderer.frame_stats;
            info.ui_ms = ui_ms;
            info.encode_ms = encode_ms;
            info.last = FrameTimes {
                ui_ms,
                encode_ms,
                gpu_ms: info.gpu.gpu_ms_last,
                interval_ms: last_frame.elapsed().as_secs_f32() * 1000.0,
            };
            info.interval_ms = info.last.interval_ms;
            last_frame = Instant::now();
            present(&mut output, &offscreen, input.pos)?;
            let mut close = false;
            for command in std::mem::take(&mut ctx.host_commands) {
                match command {
                    HostCommand::Close => close = true,
                    HostCommand::OpenUrl(u) => {
                        if u.starts_with("https://") || u.starts_with("http://") {
                            let _ = std::process::Command::new("xdg-open").arg(u).spawn();
                        }
                    }
                    HostCommand::Copy(_) | HostCommand::Hide | HostCommand::Show => {}
                }
            }
            if close {
                return Ok(());
            }
        }

        let now_time = start.elapsed().as_secs_f64();
        let mut timeout_ms = if ctx.wants_repaint() {
            let left = frame_budget.saturating_sub(last_frame.elapsed());
            left.as_millis().min(16) as i32
        } else if let Some(deadline) = ctx.repaint_deadline() {
            (((deadline - now_time) * 1000.0).clamp(0.0, 1000.0)) as i32
        } else {
            250
        };
        if timeout_ms < 0 {
            timeout_ms = 0;
        }
        let mut fds = input.poll_fds(&waker_fd);
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if n > 0 {
            if fds[0].revents & libc::POLLIN != 0 {
                drain_waker(&waker_fd);
            }
            let mut got = Vec::new();
            input.read(screen, &mut got);
            if !got.is_empty() {
                events.extend(got);
                redraw = true;
            }
        }
        if ctx.wants_repaint() || ctx.repaint_deadline().is_some_and(|d| start.elapsed().as_secs_f64() >= d) {
            redraw = true;
        }
        if start.elapsed() >= Duration::from_secs(3600 * 24 * 365) {
            break;
        }
    }
    Ok(())
}
