//! Glass effects, part two: real translucency where it helps.
//!
//! Two pieces, both off with Settings > Glass effects and both falling back to
//! the opaque layers of `theme` whenever they are unavailable:
//!
//! * **Native backdrop** (title bar and sidebar). The window is created with a
//!   transparent framebuffer (winit enables DWM's per-pixel alpha for it) and
//!   asks the Desktop Window Manager for a system backdrop material through the
//!   documented `DWMWA_SYSTEMBACKDROP_TYPE` attribute (Windows 11 22H2+). DWM
//!   composites and blurs the material itself, so Warden does no blur work for
//!   it and nothing is redrawn when what is behind the window changes. The
//!   base layer is then painted with the theme's base colour at partial
//!   opacity on top, so every theme keeps its own tint; the content sheet
//!   stays almost opaque and crisp. Used only when the framebuffer really has
//!   alpha, the call succeeds and Windows' own "Transparency effects" are on;
//!   otherwise the base is painted solid exactly as before.
//!
//! * **Frosted floating surfaces** (menus, combo lists, tooltips, dialogs,
//!   toasts, the tour callout). Right before such a surface is drawn, a GL
//!   paint callback copies the pixels under it, blurs them at half resolution
//!   (one horizontal and one vertical 9-tap Gaussian pass) and draws the
//!   result clipped to the surface's rounded rectangle; the surface itself is
//!   then painted with a translucent fill. Only the area under visible popups
//!   is processed, only on frames egui repaints anyway (Warden repaints on
//!   input, not continuously), and blurs never stack. If the shaders cannot be
//!   built the popups stay opaque.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Id, LayerId, Order, Rect};
use eframe::glow::{self, HasContext};

// ---------------------------------------------------------------------------
// Native backdrop (DWM)
// ---------------------------------------------------------------------------

/// Which system material DWM draws behind the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    /// `DWMSBT_TRANSIENTWINDOW`: Acrylic, a blur of whatever is behind the
    /// window. The most visible; DWM shows a solid colour while inactive.
    Acrylic,
    /// `DWMSBT_MAINWINDOW`: Mica, tinted by the desktop wallpaper only.
    Mica,
    /// `DWMSBT_TABBEDWINDOW`: Mica Alt, a stronger wallpaper tint.
    MicaAlt,
}

impl Material {
    fn dwm_value(self) -> i32 {
        match self {
            Material::Mica => 2,
            Material::Acrylic => 3,
            Material::MicaAlt => 4,
        }
    }

    /// `WARDEN_BACKDROP=mica|mica-alt|acrylic|none` picks the material for
    /// testing (test instances only); `None` means "no native backdrop" (the
    /// opaque fallback).
    fn from_env() -> Option<Option<Material>> {
        if !crate::util::test_instance() {
            return None;
        }
        let v = std::env::var("WARDEN_BACKDROP").ok()?;
        Some(match v.trim().to_ascii_lowercase().as_str() {
            "mica" => Some(Material::Mica),
            "mica-alt" | "micaalt" | "tabbed" => Some(Material::MicaAlt),
            "acrylic" => Some(Material::Acrylic),
            _ => None,
        })
    }
}

/// The material Warden uses: Acrylic. Mica only samples the wallpaper, so
/// with Warden's own tint on top it was hard to tell from the opaque mode;
/// Acrylic shows the windows behind as soft shapes, which is the point.
const DEFAULT_MATERIAL: Material = Material::Acrylic;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMSBT_NONE: i32 = 1;

/// How often Windows' "Transparency effects" switch is re-read (one registry
/// value; also re-read whenever the window gains focus).
const RECHECK_SECS: u64 = 10;

#[derive(Default)]
pub struct NativeBackdrop {
    /// What was last sent to DWM: (backdrop type, dark mode, hwnd).
    applied: Option<(i32, bool, isize)>,
    /// DWM refused the attribute (older Windows): never ask again.
    unsupported: bool,
    /// The GL framebuffer has an alpha channel (checked once).
    framebuffer_alpha: Option<bool>,
    /// Windows' Settings > Personalisation > Colours > Transparency effects.
    transparency_on: Option<bool>,
    checked_at: Option<std::time::Instant>,
    was_focused: bool,
    /// Window whose blur-behind mode was turned off (see `plain_composition`).
    plain_hwnd: isize,
}

impl NativeBackdrop {
    /// Bring DWM in line with the wanted state and say whether the native
    /// backdrop is actually showing this frame.
    pub fn sync(&mut self, ctx: &egui::Context, frame: &eframe::Frame, hwnd: isize, glass: bool, dark: bool) -> bool {
        if self.framebuffer_alpha.is_none() {
            self.framebuffer_alpha = Some(frame.gl().is_some_and(|gl| framebuffer_has_alpha(gl)));
        }
        if hwnd != 0 && self.plain_hwnd != hwnd {
            plain_composition(hwnd);
            self.plain_hwnd = hwnd;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let stale = self.checked_at.is_none_or(|t| t.elapsed().as_secs() >= RECHECK_SECS);
        if stale || (focused && !self.was_focused) {
            self.transparency_on = Some(windows_transparency_effects());
            self.checked_at = Some(std::time::Instant::now());
        }
        self.was_focused = focused;

        let forced = Material::from_env();
        let material = forced.unwrap_or(Some(DEFAULT_MATERIAL));
        // An explicit WARDEN_BACKDROP (testing) skips the Windows setting check.
        let possible = !self.unsupported
            && hwnd != 0
            && self.framebuffer_alpha == Some(true)
            && (forced.is_some() || self.transparency_on != Some(false));
        let want = match material {
            Some(m) if glass && possible => m.dwm_value(),
            _ => DWMSBT_NONE,
        };
        if self.applied != Some((want, dark, hwnd)) && hwnd != 0 && !self.unsupported {
            // System backdrops draw only in the frame; extend it over the whole
            // window while one is wanted, back to none otherwise.
            extend_frame(hwnd, want != DWMSBT_NONE);
            // Dark title-area material for dark themes; harmless if refused.
            let _ = set_dwm_i32(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
            if set_dwm_i32(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, want).is_err() {
                // Windows 10 or Windows 11 before 22H2: no system backdrops.
                self.unsupported = true;
                self.applied = None;
                return false;
            }
            self.applied = Some((want, dark, hwnd));
            debug_log(&format!(
                "backdrop want={want} alpha={:?} transparency={:?} hwnd={hwnd}",
                self.framebuffer_alpha, self.transparency_on
            ));
        }
        want != DWMSBT_NONE && !self.unsupported
    }
}

/// Does the default framebuffer have an alpha channel (needed for the
/// backdrop to show through)? Queried once, read-only.
fn framebuffer_has_alpha(gl: &glow::Context) -> bool {
    // SAFETY: called from eframe's update with its GL context current; a
    // read-only query of the default framebuffer's back buffer.
    unsafe {
        let prev = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        let bits = gl.get_framebuffer_attachment_parameter_i32(
            glow::FRAMEBUFFER,
            glow::BACK_LEFT,
            glow::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE,
        );
        let err = gl.get_error();
        gl.bind_framebuffer(glow::FRAMEBUFFER, prev);
        err == glow::NO_ERROR && bits >= 8
    }
}

/// `DwmSetWindowAttribute` with a 4-byte value. Err = the HRESULT.
fn set_dwm_i32(hwnd: isize, attr: u32, value: i32) -> Result<(), i32> {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    // SAFETY: hwnd is this frame's handle of our own top-level window; the
    // value is a 4-byte i32 on our stack, as both attributes document.
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd as windows_sys::Win32::Foundation::HWND,
            attr,
            &value as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

/// Windows' own "Transparency effects" switch (read only). Missing value =
/// on, the Windows default.
fn windows_transparency_effects() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    let key = winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    !matches!(key.and_then(|k| k.get_value::<u32, _>("EnableTransparency")), Ok(0))
}

// ---------------------------------------------------------------------------
// Frosted floating surfaces (GL)
// ---------------------------------------------------------------------------

/// 0 = not tried yet, 1 = ready, 2 = could not be built (stay opaque).
static FROST: AtomicU8 = AtomicU8::new(0);

/// Are frosted popups available on this machine?
pub fn frost_available() -> bool {
    FROST.load(Ordering::Relaxed) == 1
}

/// Corner radius of the blurred patch (matches menus, tooltips and dialogs
/// closely enough: the patch shows only through the translucent fill).
const PATCH_RADIUS: f32 = 8.0;
/// Extra source pixels around a patch so its edges blur real neighbours.
const PATCH_PAD_PX: i32 = 16;
/// Popups larger than this share of the window (the tour's dimming layer, a
/// modal's backdrop) are never blurred.
const MAX_SHARE: f32 = 0.6;

pub struct Frost {
    gl: Arc<Mutex<Option<BlurGl>>>,
}

impl Frost {
    /// Build the shaders once with eframe's GL context. On failure popups
    /// simply stay opaque.
    pub fn new(gl: Option<&Arc<glow::Context>>) -> Self {
        let built = gl.and_then(|gl| {
            // SAFETY: creation-time call with eframe's context current.
            unsafe { BlurGl::new(gl) }
        });
        FROST.store(if built.is_some() { 1 } else { 2 }, Ordering::Relaxed);
        Frost { gl: Arc::new(Mutex::new(built)) }
    }

    /// Queue blurred patches under this frame's visible floating surfaces.
    /// Call at the very end of the frame, after every popup has been shown.
    pub fn paint(&self, ctx: &egui::Context, enabled: bool) {
        if !enabled || !frost_available() {
            return;
        }
        let screen = ctx.screen_rect();
        let mut middle = Vec::new(); // under menus, combos, dialogs (Foreground)
        let mut top = Vec::new(); // under tooltips, toasts, the tour callout (Tooltip)
        let layers = ctx.memory(|m| m.areas().visible_layer_ids());
        for layer in layers {
            if !matches!(layer.order, Order::Foreground | Order::Tooltip) {
                continue;
            }
            // Painted this frame? (A popup that just closed must not leave a patch.)
            if !ctx.graphics(|g| g.get(layer).is_some_and(|l| !l.is_empty())) {
                continue;
            }
            let Some(rect) = ctx.memory(|m| m.area_rect(layer.id)) else { continue };
            let rect = rect.intersect(screen);
            if rect.width() < 8.0 || rect.height() < 8.0 || rect.area() > MAX_SHARE * screen.area() {
                continue;
            }
            if layer.order == Order::Tooltip {
                top.push(rect);
            } else {
                middle.push(rect);
            }
        }
        // Non-area layers draw after every area layer of the same order, so a
        // Middle layer sits above the pages and below all Foreground popups,
        // and a Foreground layer below all tooltips.
        for (order, rects) in [(Order::Middle, middle), (Order::Foreground, top)] {
            if rects.is_empty() {
                continue;
            }
            let gl = self.gl.clone();
            let cb = eframe::egui_glow::CallbackFn::new(move |info, painter| {
                if let Ok(mut guard) = gl.lock() {
                    if let Some(blur) = guard.as_mut() {
                        // SAFETY: inside egui_glow's paint pass with its context
                        // current; egui_glow restores its own state afterwards.
                        unsafe { blur.run(painter.gl(), &info, &rects) };
                    }
                }
            });
            ctx.layer_painter(LayerId::new(order, Id::new(("warden_frost", order as u8))))
                .add(egui::PaintCallback { rect: screen, callback: Arc::new(cb) });
        }
    }
}

struct BlurGl {
    program: glow::Program,
    vao: glow::VertexArray,
    src: glow::Texture,
    mid: glow::Texture,
    fbo: glow::Framebuffer,
    src_size: [i32; 2],
    mid_size: [i32; 2],
    u_tex: Option<glow::UniformLocation>,
    u_dir: Option<glow::UniformLocation>,
    u_uv: Option<glow::UniformLocation>,
    u_mask: Option<glow::UniformLocation>,
}

const VERTEX: &str = r#"
out vec2 v_t;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float((gl_VertexID >> 1) & 1));
    v_t = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const FRAGMENT: &str = r#"
uniform sampler2D u_tex;
uniform vec2 u_dir;   // one tap step in uv
uniform vec4 u_uv;    // source uv rectangle (min.xy, max.xy)
uniform vec4 u_mask;  // patch size in px (xy), corner radius in px (z, 0 = none)
in vec2 v_t;
out vec4 o_color;
void main() {
    vec2 uv = mix(u_uv.xy, u_uv.zw, v_t);
    vec4 c = texture(u_tex, uv) * 0.2270270270;
    c += (texture(u_tex, uv + u_dir * 1.3846153846) + texture(u_tex, uv - u_dir * 1.3846153846)) * 0.3162162162;
    c += (texture(u_tex, uv + u_dir * 3.2307692308) + texture(u_tex, uv - u_dir * 3.2307692308)) * 0.0702702703;
    float a = 1.0;
    if (u_mask.z > 0.0) {
        vec2 p = (v_t - 0.5) * u_mask.xy;
        vec2 q = abs(p) - (u_mask.xy * 0.5 - u_mask.z);
        float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_mask.z;
        a = clamp(0.5 - d, 0.0, 1.0);
    }
    o_color = c * a;
}
"#;

impl BlurGl {
    unsafe fn new(gl: &glow::Context) -> Option<Self> {
        let version = eframe::egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return None; // needs gl_VertexID and in/out (GL 3 / GLES 3)
        }
        let header = format!("{}\nprecision highp float;\n", version.version_declaration());
        let program = gl.create_program().ok()?;
        let mut shaders = Vec::new();
        for (kind, src) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
            let s = gl.create_shader(kind).ok()?;
            gl.shader_source(s, &format!("{header}{src}"));
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                gl.delete_shader(s);
                gl.delete_program(program);
                return None;
            }
            gl.attach_shader(program, s);
            shaders.push(s);
        }
        gl.link_program(program);
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        if !gl.get_program_link_status(program) {
            gl.delete_program(program);
            return None;
        }
        let texture = || -> Option<glow::Texture> {
            let t = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            Some(t)
        };
        let blur = BlurGl {
            u_tex: gl.get_uniform_location(program, "u_tex"),
            u_dir: gl.get_uniform_location(program, "u_dir"),
            u_uv: gl.get_uniform_location(program, "u_uv"),
            u_mask: gl.get_uniform_location(program, "u_mask"),
            program,
            vao: gl.create_vertex_array().ok()?,
            src: texture()?,
            mid: texture()?,
            fbo: gl.create_framebuffer().ok()?,
            src_size: [0, 0],
            mid_size: [0, 0],
        };
        (gl.get_error() == glow::NO_ERROR).then_some(blur)
    }

    /// Grow `tex` (tracked in `size`) to at least w x h; never shrinks.
    unsafe fn ensure(gl: &glow::Context, tex: glow::Texture, size: &mut [i32; 2], w: i32, h: i32) {
        if size[0] >= w && size[1] >= h {
            return;
        }
        let (nw, nh) = (w.max(size[0]).max(64), h.max(size[1]).max(64));
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            nw,
            nh,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        *size = [nw, nh];
    }

    unsafe fn run(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo, rects: &[Rect]) {
        let [sw, sh] = [info.screen_size_px[0] as i32, info.screen_size_px[1] as i32];
        let ppp = info.pixels_per_point;
        let target = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
        gl.disable(glow::SCISSOR_TEST);
        gl.use_program(Some(self.program));
        gl.bind_vertex_array(Some(self.vao));
        gl.active_texture(glow::TEXTURE0);
        gl.uniform_1_i32(self.u_tex.as_ref(), 0);

        for r in rects {
            // Patch in framebuffer pixels (GL origin bottom-left).
            let x0 = (r.min.x * ppp).round() as i32;
            let x1 = (r.max.x * ppp).round() as i32;
            let y0 = sh - (r.max.y * ppp).round() as i32;
            let y1 = sh - (r.min.y * ppp).round() as i32;
            let (x0, x1, y0, y1) = (x0.max(0), x1.min(sw), y0.max(0), y1.min(sh));
            let (pw, ph) = (x1 - x0, y1 - y0);
            if pw < 4 || ph < 4 {
                continue;
            }
            // Source region: the patch plus padding, inside the framebuffer.
            let (sx0, sy0) = ((x0 - PATCH_PAD_PX).max(0), (y0 - PATCH_PAD_PX).max(0));
            let (sx1, sy1) = ((x1 + PATCH_PAD_PX).min(sw), (y1 + PATCH_PAD_PX).min(sh));
            let (rw, rh) = (sx1 - sx0, sy1 - sy0);

            // 1. Copy what is under the patch.
            Self::ensure(gl, self.src, &mut self.src_size, rw, rh);
            gl.bind_framebuffer(glow::FRAMEBUFFER, target);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.src));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, sx0, sy0, rw, rh);

            // 2. Horizontal pass into a half-resolution texture.
            let (mw, mh) = ((rw + 1) / 2, (rh + 1) / 2);
            Self::ensure(gl, self.mid, &mut self.mid_size, mw, mh);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.mid), 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                break;
            }
            gl.viewport(0, 0, mw, mh);
            gl.disable(glow::BLEND);
            let [stw, sth] = [self.src_size[0] as f32, self.src_size[1] as f32];
            gl.uniform_4_f32(self.u_uv.as_ref(), 0.0, 0.0, rw as f32 / stw, rh as f32 / sth);
            gl.uniform_2_f32(self.u_dir.as_ref(), 2.0 / stw, 0.0);
            gl.uniform_4_f32(self.u_mask.as_ref(), 0.0, 0.0, 0.0, 0.0);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            // 3. Vertical pass back into the frame, clipped to the rounded patch.
            gl.bind_framebuffer(glow::FRAMEBUFFER, target);
            gl.viewport(x0, y0, pw, ph);
            gl.enable(glow::BLEND);
            gl.blend_equation(glow::FUNC_ADD);
            gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.mid));
            let [mtw, mth] = [self.mid_size[0] as f32, self.mid_size[1] as f32];
            let to_uv = |px: i32, origin: i32, span: i32, half: i32, tex: f32| {
                (px - origin) as f32 / span as f32 * half as f32 / tex
            };
            gl.uniform_4_f32(
                self.u_uv.as_ref(),
                to_uv(x0, sx0, rw, mw, mtw),
                to_uv(y0, sy0, rh, mh, mth),
                to_uv(x1, sx0, rw, mw, mtw),
                to_uv(y1, sy0, rh, mh, mth),
            );
            gl.uniform_2_f32(self.u_dir.as_ref(), 0.0, 1.0 / mth);
            gl.uniform_4_f32(self.u_mask.as_ref(), pw as f32, ph as f32, PATCH_RADIUS * ppp, 0.0);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }

        gl.bind_framebuffer(glow::FRAMEBUFFER, target);
        gl.bind_vertex_array(None);
        gl.bind_texture(glow::TEXTURE_2D, None);
        if gl.get_error() != glow::NO_ERROR {
            // Something on this driver disagrees: stay opaque from now on.
            FROST.store(2, Ordering::Relaxed);
        }
    }
}

/// Extend the DWM frame over the client area (`full`) or remove it, so a
/// system backdrop shows behind every transparent pixel.
///
/// The frame is extended from the bottom edge only, by more than any window
/// height, rather than with the "sheet of glass" margins (-1). The -1 form
/// gives the extended frame a caption strip, and because the window keeps
/// WS_SYSMENU / WS_MINIMIZEBOX / WS_MAXIMIZEBOX (winit sets them on every
/// window; Alt+Space, snapping and the taskbar menu rely on them) DWM drew its
/// own minimize / maximize / close buttons there, on top of Warden's title bar.
/// With no top margin there is no caption strip to draw them in.
fn extend_frame(hwnd: isize, full: bool) {
    use windows_sys::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows_sys::Win32::UI::Controls::MARGINS;
    let bottom = if full { i16::MAX as i32 } else { 0 };
    let margins = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: bottom };
    // SAFETY: our own top-level window; MARGINS lives on our stack for the call.
    unsafe {
        DwmExtendFrameIntoClientArea(hwnd as windows_sys::Win32::Foundation::HWND, &margins);
    }
}

/// `WARDEN_GLASS_LOG=<file name>` appends composition decisions to that file
/// in the data folder (test instances only, so always a scratch folder; any
/// folders in the value are ignored). Nothing is written otherwise.
fn debug_log(line: &str) {
    if !crate::util::test_instance() {
        return;
    }
    let Some(name) = std::env::var_os("WARDEN_GLASS_LOG") else { return };
    if let Some(name) = std::path::Path::new(&name).file_name() {
        use std::io::Write;
        let path = crate::util::data_dir().join(name);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Undo winit's blur-behind on our transparent window. winit enables
/// `DwmEnableBlurBehindWindow` (empty region) for every transparent window,
/// and Windows 11 does not round the corners of a window composed that way,
/// so the window showed square corners even with glass off. Transparency for
/// the backdrop comes from the extended frame (`extend_frame`) instead, which
/// keeps DWM's rounded corners, border and shadow.
fn plain_composition(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_ENABLE, DWM_BLURBEHIND};
    let bb = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE,
        fEnable: 0,
        hRgnBlur: core::ptr::null_mut(),
        fTransitionOnMaximized: 0,
    };
    // SAFETY: our own top-level window; the struct lives on our stack.
    let hr = unsafe { DwmEnableBlurBehindWindow(hwnd as windows_sys::Win32::Foundation::HWND, &bb) };
    debug_log(&format!("blur-behind off hr={hr:#x}"));
}
