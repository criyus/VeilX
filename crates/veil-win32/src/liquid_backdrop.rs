//! Dedicated Direct3D 11 + DXGI Desktop Duplication + DirectComposition SwapChain + 3-Pass HLSL
//! Optical Liquid Glass backdrop engine for the main VeilX Island overlay.
//!
//! Pipeline architecture (100% GPU VRAM — zero `BitBlt`, zero `GetDIBits`, zero CPU readback):
//! - Dedicated click-through `WS_POPUP` HWND (`WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT |
//!   WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`) placed directly behind the Slint
//!   overlay HWND without modifying DWM attributes on any Slint window.
//! - Hybrid GPU / Optimus aware: enumerates `IDXGIFactory1::EnumAdapters1` + `EnumOutputs` to
//!   create the `ID3D11Device` on the exact physical adapter driving the target monitor, and
//!   cleanly recreates the device on adapter switches or `DXGI_ERROR_DEVICE_REMOVED` / `RESET`
//!   with exponential backoff (`150ms -> 300ms -> 600ms -> 1000ms`).
//! - Zero idle spin & minimal VRAM bandwidth: blocks directly inside `AcquireNextFrame(50)`
//!   (no `DwmFlush()` polling loop) and copies strictly the island's `(w + 2*pad, h + 2*pad)`
//!   region via `CopySubresourceRegion` (zero full-screen `CopyResource`).
//! - Pass 1 (`ps_blur_h`) & Pass 2 (`ps_blur_v`): 13-tap separable Gaussian blur (`sigma = 2.8`,
//!   7 hardware bilinear fetches per pass) clamped strictly to valid monitor UV bounds.
//! - Pass 3 (`ps_liquid`): SDF-masked (`Ada` rounded pill & `Çentik` seamless concave-ear notch)
//!   optical bevel refraction (`22px` bezel, `pow(t, 2.2)`), sharp+blurred rim lens blend,
//!   rim-only chromatic dispersion, live `transparency` (`0.0..=1.0`) adaptive smoked tint,
//!   frosted sheen, single thin specular rim, and micro IGN dither outputting premultiplied alpha.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use veil_core::DEFAULT_LIQUID_TRANSPARENCY;
use windows::core::{s, w, Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    E_ACCESSDENIED, FALSE, HMODULE, HWND, LPARAM, LRESULT, LUID, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory2,
    IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication, IDXGISwapChain1, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_MORE_DATA,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, HTTRANSPARENT, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOWPOS, WM_MOUSEACTIVATE, WM_NCACTIVATE,
    WM_NCHITTEST, WM_WINDOWPOSCHANGING, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const BACKDROP_CLASS_NAME: PCWSTR = w!("VeilXLiquidBackdropWindow");
const CAPTURE_PAD_PX: i32 = 24;
const ACQUIRE_IDLE_TIMEOUT_MS: u32 = 100;
const ACQUIRE_ACTIVE_TIMEOUT_MS: u32 = 16;
const ACTIVE_BURST_WINDOW: Duration = Duration::from_millis(220);
const SELF_PRESENT_ECHO_WINDOW: Duration = Duration::from_millis(120);
const SELF_ECHO_MARGIN_PX: i32 = 2;
const BACKOFF_INITIAL_MS: u64 = 150;
const BACKOFF_MAX_MS: u64 = 1000;
const BACKOFF_WARN_COOLDOWN: Duration = Duration::from_secs(30);

static BACKDROP_CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

/// Physical-pixel geometry describing the active island shell and fixed overlay canvas
/// for the Liquid Glass shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidShellGeometry {
    /// Physical desktop X coordinate of the main shell body (excluding concave notch ears).
    pub x: i32,
    /// Physical desktop Y coordinate of the shell top edge.
    pub y: i32,
    /// Physical width of the main shell body (excluding concave notch ears).
    pub width: i32,
    /// Physical height of the shell.
    pub height: i32,
    /// Physical corner radius (`Ada`: all 4 corners; `Çentik`: bottom 2 corners).
    pub corner_radius: f32,
    /// `true` when `CornerStyle::Notch` (`Çentik`) is active.
    pub is_notch: bool,
    /// Physical concave ear radius when `is_notch` is `true` (`0.0` in `Ada` mode).
    pub ear_radius: f32,
    /// Physical desktop X coordinate of the fixed overlay canvas (`GetWindowRect(slint_hwnd)`).
    pub canvas_x: i32,
    /// Physical desktop Y coordinate of the fixed overlay canvas.
    pub canvas_y: i32,
    /// Physical width of the fixed overlay canvas (sized once per monitor/DPI, never on hover).
    pub canvas_w: i32,
    /// Physical height of the fixed overlay canvas (sized once per monitor/DPI, never on hover).
    pub canvas_h: i32,
}

/// 16-byte-aligned constant buffer mirroring `cbuffer LiquidParams : register(b0)` offset-for-offset:
/// - Register `c0` (`0..16`):  `rect_size.xy`, `pad`, `corner_radius`
/// - Register `c1` (`16..32`): `is_notch`, `ear_radius`, `tex_size.xy`
/// - Register `c2` (`32..48`): `src_offset.xy`, `uv_min.xy`
/// - Register `c3` (`48..64`): `uv_max.xy`, `transparency`, `_pad0`
/// - Register `c4` (`64..80`): `shell_origin.xy`, `_pad1.xy`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct LiquidConstants {
    rect_size: [f32; 2],
    pad: f32,
    corner_radius: f32,
    is_notch: u32,
    ear_radius: f32,
    tex_size: [f32; 2],
    src_offset: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    transparency: f32,
    _pad0: f32,
    shell_origin: [f32; 2],
    _pad1: [f32; 2],
}

const _: () = assert!(size_of::<LiquidConstants>() == 80);
const _: () = assert!(size_of::<LiquidConstants>().is_multiple_of(16));

const LIQUID_SHADER_HLSL: &str = r#"
Texture2D<float4> InputTex : register(t0);
Texture2D<float4> SharpSrcTex : register(t1);
SamplerState LinearClamp : register(s0);

cbuffer LiquidParams : register(b0) {
    float2 rect_size;      // c0.xy (offset  0..8)
    float  pad;            // c0.z  (offset  8..12)
    float  corner_radius;  // c0.w  (offset 12..16)
    uint   is_notch;       // c1.x  (offset 16..20)
    float  ear_radius;     // c1.y  (offset 20..24)
    float2 tex_size;       // c1.zw (offset 24..32)
    float2 src_offset;     // c2.xy (offset 32..40)
    float2 uv_min;         // c2.zw (offset 40..48)
    float2 uv_max;         // c3.xy (offset 48..56)
    float  transparency;   // c3.z  (offset 56..60)
    float  _pad0;          // c3.w  (offset 60..64)
    float2 shell_origin;   // c4.xy (offset 64..72)
    float2 _pad1;          // c4.zw (offset 72..80)
};

struct VSOut {
    float4 pos : SV_Position;
};

VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

// Exact 13-tap Gaussian kernel (sigma = 2.8) folded into 7 hardware bilinear fetches.
float4 separable_blur(float2 pixel_pos, float2 axis) {
    float2 inv_size = 1.0 / max(tex_size, float2(1.0, 1.0));
    float2 base_uv = pixel_pos * inv_size;

    const float w0 = 0.1453284;
    const float w1 = 0.2489555;
    const float w2 = 0.1342438;
    const float w3 = 0.0441365;

    const float o1 = 1.4523134;
    const float o2 = 3.3902102;
    const float o3 = 5.3314740;

    float2 step1 = axis * (o1 * inv_size);
    float2 step2 = axis * (o2 * inv_size);
    float2 step3 = axis * (o3 * inv_size);

    float4 acc = InputTex.SampleLevel(LinearClamp, clamp(base_uv, uv_min, uv_max), 0.0) * w0;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv + step1, uv_min, uv_max), 0.0) * w1;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv - step1, uv_min, uv_max), 0.0) * w1;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv + step2, uv_min, uv_max), 0.0) * w2;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv - step2, uv_min, uv_max), 0.0) * w2;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv + step3, uv_min, uv_max), 0.0) * w3;
    acc += InputTex.SampleLevel(LinearClamp, clamp(base_uv - step3, uv_min, uv_max), 0.0) * w3;
    return float4(acc.rgb, 1.0);
}

// Pass 1: Horizontal 13-tap separable Gaussian blur.
float4 ps_blur_h(VSOut input) : SV_Target {
    return separable_blur(input.pos.xy, float2(1.0, 0.0));
}

// Pass 2: Vertical 13-tap separable Gaussian blur.
float4 ps_blur_v(VSOut input) : SV_Target {
    return separable_blur(input.pos.xy, float2(0.0, 1.0));
}

float shape_sdf(float2 p) {
    if (is_notch == 0) {
        float2 half_size = rect_size * 0.5;
        float r = min(corner_radius, min(half_size.x, half_size.y));
        float2 q = abs(p - half_size) - (half_size - r);
        return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
    }

    float e = max(ear_radius, 0.0);
    float hw = max(rect_size.x * 0.5 - e, 1.0);
    float h = max(rect_size.y, 1.0);
    float r = min(corner_radius, min(hw, h));
    float2 q = float2(abs(p.x - rect_size.x * 0.5), p.y);

    // Main notch body: flat top at y=0, rounded bottom corners with radius r.
    float ext_hh = (h + r) * 0.5;
    float2 body_b = float2(hw, ext_hh) - r;
    float2 body_p = float2(q.x, abs(q.y - (h - r) * 0.5));
    float2 body_d = body_p - body_b;
    float d_rbox = min(max(body_d.x, body_d.y), 0.0) + length(max(body_d, 0.0)) - r;
    float d_body = max(d_rbox, -q.y);

    if (e <= 0.5) {
        return d_body;
    }

    // Seamless concave top ears without any internal seam along x = hw.
    float2 tb_d = float2(q.x - (hw + e), abs(q.y - 0.5 * e) - 0.5 * e);
    float d_top_band = min(max(tb_d.x, tb_d.y), 0.0) + length(max(tb_d, 0.0));
    float d_union = min(d_body, d_top_band);
    float d_cut = e - length(q - float2(hw + e, e));
    return max(d_union, d_cut);
}

float2 shape_normal(float2 p) {
    float eps = 1.0;
    float dx = shape_sdf(p + float2(eps, 0.0)) - shape_sdf(p - float2(eps, 0.0));
    float dy = shape_sdf(p + float2(0.0, eps)) - shape_sdf(p - float2(0.0, eps));
    float2 g = float2(dx, dy);
    float len = length(g);
    return (len > 1e-4) ? (g / len) : float2(0.0, -1.0);
}

float2 px_to_uv(float2 sample_px) {
    float2 uv = sample_px / max(tex_size, float2(1.0, 1.0));
    return clamp(uv, uv_min, uv_max);
}

// Pass 3: Single-rim optical Liquid Glass composite blending blurred center (`InputTex`)
// with sharp raw desktop refraction (`SharpSrcTex`) along the outer 22px curved lens bezel.
float4 ps_liquid(VSOut input) : SV_Target {
    float2 p = input.pos.xy - shell_origin;
    float d = shape_sdf(p);

    // Smooth anti-aliased coverage for premultiplied alpha output.
    float mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (mask <= 0.001) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }

    // 1:1 physical pixel coordinate inside `blur_v_tex` and `src_tex` (fixed canvas anchored).
    float2 base_px = input.pos.xy + src_offset;

    // Convex glass bezel refraction concentrated along the outer 22px rim.
    float dist = max(-d, 0.0);
    const float bezel = 22.0;
    float t = saturate(1.0 - dist / bezel);
    float lens = pow(t, 2.2);
    float2 grad = shape_normal(p);

    float2 refracted_px = base_px - grad * (lens * 16.0);

    // Rim-only optical chromatic dispersion (zero fringing across center text).
    float ca = pow(t, 3.0) * 1.4;
    float2 uv_r = px_to_uv(refracted_px + grad * ca);
    float2 uv_g = px_to_uv(refracted_px);
    float2 uv_b = px_to_uv(refracted_px - grad * ca);

    // Frosted blurred body + crisp optical lens edge blending raw captured source on the rim.
    float3 blur_col = float3(
        InputTex.SampleLevel(LinearClamp, uv_r, 0.0).r,
        InputTex.SampleLevel(LinearClamp, uv_g, 0.0).g,
        InputTex.SampleLevel(LinearClamp, uv_b, 0.0).b
    );
    float3 sharp_col = float3(
        SharpSrcTex.SampleLevel(LinearClamp, uv_r, 0.0).r,
        SharpSrcTex.SampleLevel(LinearClamp, uv_g, 0.0).g,
        SharpSrcTex.SampleLevel(LinearClamp, uv_b, 0.0).b
    );
    float3 glass_rgb = lerp(blur_col, sharp_col, pow(t, 1.8) * 0.65);

    // 1.20x saturation preservation to keep wallpaper hues rich beneath the glass.
    float raw_luma = dot(glass_rgb, float3(0.2126, 0.7152, 0.0722));
    glass_rgb = saturate(lerp(float3(raw_luma, raw_luma, raw_luma), glass_rgb, 1.20));

    // Live transparency-scaled smoked glass tint:
    //   0.00 (0%)   -> dark dense smoked glass (0.68..0.78)
    //   0.60 (60%)  -> balanced Liquid Glass   (0.24..0.44)
    //   1.00 (100%) -> ultra-clear crystal     (0.08..0.18)
    float t_tr = saturate(transparency);
    float dark_tint = (t_tr < 0.6)
        ? lerp(0.68, 0.24, t_tr / 0.6)
        : lerp(0.24, 0.08, (t_tr - 0.6) / 0.4);
    float bright_tint = (t_tr < 0.6)
        ? lerp(0.78, 0.44, t_tr / 0.6)
        : lerp(0.44, 0.18, (t_tr - 0.6) / 0.4);
    float smoked_alpha = lerp(dark_tint, bright_tint, smoothstep(0.12, 0.88, raw_luma));
    float3 smoked_tint = float3(10.0 / 255.0, 12.0 / 255.0, 16.0 / 255.0);
    glass_rgb = lerp(glass_rgb, smoked_tint, smoked_alpha);

    // Subtle frosted glass surface sheen balanced gently across transparency so both
    // dark wallpapers and 100% clarity preserve glass tangibility and white text contrast.
    float v = saturate(p.y / max(rect_size.y, 1.0));
    float frost_scale = lerp(0.65, 1.12, t_tr);
    float3 frost_sheen = float3(0.92, 0.96, 1.0) * ((0.042 + 0.032 * (1.0 - v)) * frost_scale);
    glass_rgb = saturate(glass_rgb + frost_sheen);

    // Single, thin (~1.0px), natural specular glass border (no double inner rings).
    float2 light_key = normalize(float2(-0.55, -0.83));
    float2 light_bounce = normalize(float2(0.55, 0.83));
    float ndl_key = saturate(dot(grad, light_key));
    float ndl_bounce = saturate(dot(grad, light_bounce));

    float rim_mask = smoothstep(1.4, 0.0, dist);
    float rim_boost = lerp(0.85, 1.16, t_tr);
    float rim_opacity = clamp(
        (0.10 + 0.14 * pow(ndl_key, 1.4) + 0.04 * pow(ndl_bounce, 1.8)) * rim_boost,
        0.10,
        0.28
    );
    // Fully attenuate specular rim along the top monitor bezel in Notch mode (`pos.y < 2.5`).
    float top_suppress = (is_notch != 0) ? smoothstep(0.0, 4.0, p.y) : 1.0;
    glass_rgb = saturate(glass_rgb + rim_mask * rim_opacity * top_suppress);

    // Micro Interleaved Gradient Noise dither (+/-0.5/255) to prevent 8-bit gradient banding.
    float ign = frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715))));
    glass_rgb = saturate(glass_rgb + (ign - 0.5) / 255.0);

    return float4(glass_rgb * mask, mask);
}
"#;

#[derive(Debug, Clone)]
struct RenderTargetState {
    visible: bool,
    shutdown: bool,
    dirty: bool,
    transparency: f32,
    canvas_x: i32,
    canvas_y: i32,
    canvas_w: i32,
    canvas_h: i32,
    shell_x: i32,
    shell_y: i32,
    shell_w: i32,
    shell_h: i32,
    corner_radius: f32,
    is_notch: bool,
    ear_radius: f32,
}

impl Default for RenderTargetState {
    fn default() -> Self {
        Self {
            visible: false,
            shutdown: false,
            dirty: false,
            transparency: f32::from(DEFAULT_LIQUID_TRANSPARENCY) / 100.0,
            canvas_x: 0,
            canvas_y: 0,
            canvas_w: 1,
            canvas_h: 1,
            shell_x: 0,
            shell_y: 0,
            shell_w: 1,
            shell_h: 1,
            corner_radius: 16.0,
            is_notch: false,
            ear_radius: 0.0,
        }
    }
}

type DeviceLostCallback = Arc<dyn Fn(&'static str) + Send + Sync>;

struct SharedRenderSync {
    state: Mutex<RenderTargetState>,
    cv: Condvar,
    on_device_lost: Mutex<Option<DeviceLostCallback>>,
}

impl SharedRenderSync {
    fn new() -> Self {
        Self {
            state: Mutex::new(RenderTargetState::default()),
            cv: Condvar::new(),
            on_device_lost: Mutex::new(None),
        }
    }

    fn set_device_lost_callback(&self, cb: DeviceLostCallback) {
        *lock_unpoisoned(&self.on_device_lost) = Some(cb);
    }

    fn notify_device_lost(&self, reason: &'static str) {
        let cb = lock_unpoisoned(&self.on_device_lost).clone();
        if let Some(callback) = cb {
            callback(reason);
        }
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn wait_unpoisoned<'a, T>(
    cv: &Condvar,
    guard: std::sync::MutexGuard<'a, T>,
) -> std::sync::MutexGuard<'a, T> {
    match cv.wait(guard) {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn sleep_interruptible(shared: &SharedRenderSync, dur: Duration) {
    let guard = lock_unpoisoned(&shared.state);
    match shared.cv.wait_timeout(guard, dur) {
        Ok((g, _)) => drop(g),
        Err(poisoned) => drop(poisoned.into_inner().0),
    }
}

fn is_device_lost_hr(hr: HRESULT) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET
}

/// Pure axis-aligned intersection test for standard Win32 half-open `RECT` bounds
/// (`[left, right) x [top, bottom)`). Edge-touching rectangles do not intersect.
pub(crate) fn rects_intersect(a: RECT, b: RECT) -> bool {
    if a.left >= a.right || a.top >= a.bottom || b.left >= b.right || b.top >= b.bottom {
        return false;
    }
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// Translates the island's padded capture rectangle from virtual-desktop coordinates into
/// DXGI monitor-local coordinates relative to `(output_origin_x, output_origin_y)`.
pub(crate) fn island_capture_rect_in_output(
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    pad: i32,
    output_origin_x: i32,
    output_origin_y: i32,
) -> RECT {
    let p = pad.max(0);
    let left = win_x.saturating_sub(p).saturating_sub(output_origin_x);
    let top = win_y.saturating_sub(p).saturating_sub(output_origin_y);
    let right = left
        .saturating_add(win_w.max(0))
        .saturating_add(p.saturating_mul(2));
    let bottom = top
        .saturating_add(win_h.max(0))
        .saturating_add(p.saturating_mul(2));
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

/// Returns `true` when `inner` is non-empty and completely contained inside `outer`.
pub(crate) fn rect_contained_in(inner: RECT, outer: RECT) -> bool {
    if inner.left >= inner.right || inner.top >= inner.bottom {
        return false;
    }
    inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

/// Classification of DXGI frame dirty/move metadata against the island capture area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetadataHit {
    /// No dirty or move rect touches the island's padded capture area.
    NoIntersection,
    /// Only dirty rects (no move rects) touch the island and every dirty rect lies strictly
    /// within the backdrop's own bounds — matching a DWM echo of our own `Present()`.
    SelfBoundsOnly,
    /// External desktop content overlapping the island actually changed.
    ExternalIntersection,
}

/// Classifies whether any DXGI `dirty_rects` entry or `move_rects` destination rectangle
/// intersects `target_rect` (all in monitor-local coordinates), and distinguishes DWM
/// self-present echoes strictly bounded by `self_echo_bounds`.
pub(crate) fn classify_metadata_intersection(
    target_rect: RECT,
    self_echo_bounds: RECT,
    dirty_rects: &[RECT],
    move_rects: &[DXGI_OUTDUPL_MOVE_RECT],
) -> MetadataHit {
    let touches_target = dirty_rects.iter().any(|&r| rects_intersect(target_rect, r))
        || move_rects
            .iter()
            .any(|m| rects_intersect(target_rect, m.DestinationRect));
    if !touches_target {
        return MetadataHit::NoIntersection;
    }
    if move_rects.is_empty()
        && !dirty_rects.is_empty()
        && dirty_rects
            .iter()
            .all(|&r| rect_contained_in(r, self_echo_bounds))
    {
        return MetadataHit::SelfBoundsOnly;
    }
    MetadataHit::ExternalIntersection
}

/// Exponential backoff tracker (`150ms -> 300ms -> 600ms -> 1000ms` cap) with rate-limited
/// warning logging (at most once per 30s) so lock-screen / UAC transitions never spam disk logs.
struct FailureBackoff {
    current_ms: u64,
    logged_streak: bool,
    last_warn_at: Option<Instant>,
}

impl FailureBackoff {
    const fn new() -> Self {
        Self {
            current_ms: BACKOFF_INITIAL_MS,
            logged_streak: false,
            last_warn_at: None,
        }
    }

    fn reset(&mut self) {
        self.current_ms = BACKOFF_INITIAL_MS;
        self.logged_streak = false;
    }

    fn next_delay(&mut self, context: &str, detail: &str) -> Duration {
        let cooldown_elapsed = self
            .last_warn_at
            .is_none_or(|prev| prev.elapsed() >= BACKOFF_WARN_COOLDOWN);
        if !self.logged_streak && cooldown_elapsed {
            warn!(context, detail, backoff_ms = self.current_ms, "Liquid Glass GPU step failed; backing off");
            self.logged_streak = true;
            self.last_warn_at = Some(Instant::now());
        } else {
            debug!(context, detail, backoff_ms = self.current_ms, "Liquid Glass retry still failing");
        }
        let delay = Duration::from_millis(self.current_ms);
        self.current_ms = self.current_ms.saturating_mul(2).min(BACKOFF_MAX_MS);
        delay
    }
}

enum EngineFault {
    DeviceLost(String),
    AdapterChanged,
    Transient(String),
}

enum CaptureOutcome {
    Updated,
    Unchanged,
    DuplicationLost,
    DeviceLost(String),
    AdapterChanged,
}

struct SelectedOutput {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
    monitor_rect: RECT,
    adapter_luid: LUID,
}

/// Enumerates all DXGI adapters and attached outputs (`IDXGIFactory1::EnumAdapters1`) to locate
/// the exact physical GPU adapter + output driving `(center_x, center_y)` — supporting hybrid
/// GPU (Optimus / Muxless) laptops where external displays are wired to a secondary adapter.
fn find_adapter_and_output_for_point(
    center_x: i32,
    center_y: i32,
) -> Result<SelectedOutput, String> {
    // SAFETY: Standard Win32 DXGI factory creation.
    let factory1: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
        .map_err(|e| format!("CreateDXGIFactory1 failed (hr={:?}): {e}", e.code()))?;

    let mut fallback: Option<SelectedOutput> = None;

    for adapter_idx in 0..16u32 {
        // SAFETY: Enumerating DXGI adapters on valid `IDXGIFactory1`.
        let adapter = match unsafe { factory1.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        // SAFETY: Reading adapter descriptor for valid `IDXGIAdapter1`.
        let adapter_luid = match unsafe { adapter.GetDesc1() } {
            Ok(d) => d.AdapterLuid,
            Err(_) => continue,
        };

        for out_idx in 0..16u32 {
            // SAFETY: Enumerating outputs attached to `adapter`.
            let output = match unsafe { adapter.EnumOutputs(out_idx) } {
                Ok(o) => o,
                Err(_) => break,
            };
            // SAFETY: Reading output desktop bounds for valid `IDXGIOutput`.
            let desc = match unsafe { output.GetDesc() } {
                Ok(d) => d,
                Err(_) => continue,
            };
            let r = desc.DesktopCoordinates;
            if center_x >= r.left && center_x < r.right && center_y >= r.top && center_y < r.bottom
            {
                return Ok(SelectedOutput {
                    adapter,
                    output,
                    monitor_rect: r,
                    adapter_luid,
                });
            }
            if fallback.is_none() {
                fallback = Some(SelectedOutput {
                    adapter: adapter.clone(),
                    output,
                    monitor_rect: r,
                    adapter_luid,
                });
            }
        }
    }

    fallback.ok_or_else(|| "No DXGI adapter with an attached display output found".to_owned())
}

/// Extended window styles required for the DirectComposition Liquid backdrop HWND so it is
/// 100% cross-process click-through (`WS_EX_LAYERED | WS_EX_TRANSPARENT`), non-activating,
/// hidden from taskbar/Alt-Tab, and never steals clicks or Z-order from the Slint overlay.
const LIQUID_BACKDROP_EX_STYLE: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
        WS_EX_NOREDIRECTIONBITMAP.0
            | WS_EX_LAYERED.0
            | WS_EX_TRANSPARENT.0
            | WS_EX_NOACTIVATE.0
            | WS_EX_TOOLWINDOW.0
            | WS_EX_TOPMOST.0,
    );

// SAFETY: Minimal Win32 window procedure for the DirectComposition Liquid backdrop HWND.
// Unconditionally returns `HTTRANSPARENT` for `WM_NCHITTEST` and `MA_NOACTIVATE` for
// `WM_MOUSEACTIVATE`, and enforces `SWP_NOACTIVATE` on `WM_WINDOWPOSCHANGING` so the backdrop
// can never capture clicks, steal focus, or promote above the Slint overlay window.
unsafe extern "system" fn backdrop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCACTIVATE => LRESULT(1),
        WM_WINDOWPOSCHANGING => {
            if lparam.0 != 0 {
                let wp = lparam.0 as *mut WINDOWPOS;
                // SAFETY: Windows passes a valid mutable `WINDOWPOS` pointer in `lparam` for
                // `WM_WINDOWPOSCHANGING`.
                unsafe {
                    (*wp).flags |= SWP_NOACTIVATE;
                }
            }
            // SAFETY: Forward `WM_WINDOWPOSCHANGING` to `DefWindowProcW` after enforcing flags.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: Standard fallback window procedure for an empty DirectComposition host window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn ensure_backdrop_class_registered() -> Result<(), String> {
    let registered = BACKDROP_CLASS_REGISTERED.get_or_init(|| {
        // SAFETY: `GetModuleHandleW(None)` retrieves the current executable instance handle.
        let hinstance = match unsafe { GetModuleHandleW(None) } {
            Ok(h) => h,
            Err(_) => return false,
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(backdrop_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: BACKDROP_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `wc` is fully initialized with a static class name and valid `wnd_proc`.
        unsafe { RegisterClassW(&wc) != 0 }
    });
    if *registered {
        Ok(())
    } else {
        Err("RegisterClassW failed for VeilXLiquidBackdropWindow".to_owned())
    }
}

fn create_backdrop_hwnd() -> Result<HWND, String> {
    ensure_backdrop_class_registered()?;
    // SAFETY: `GetModuleHandleW(None)` retrieves the current module handle.
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed (hr={:?}): {e}", e.code()))?;
    // SAFETY: Class is registered above; window starts hidden at 1x1 without stealing focus
    // and with `WS_EX_LAYERED | WS_EX_TRANSPARENT` for unconditional cross-process click-through.
    let hwnd = unsafe {
        CreateWindowExW(
            LIQUID_BACKDROP_EX_STYLE,
            BACKDROP_CLASS_NAME,
            w!("VeilX Liquid Backdrop"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW failed (hr={:?}): {e}", e.code()))?;
    Ok(hwnd)
}

fn compile_hlsl(
    source: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> Result<ID3DBlob, String> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: `source.as_ptr()` and `source.len()` describe a valid UTF-8 HLSL buffer; output
    // `ID3DBlob` pointers are valid stack locals.
    let hr = unsafe {
        D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            s!("liquid_glass.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(err) = hr {
        let detail = errors
            .as_ref()
            .map(|blob| {
                // SAFETY: `blob` is a valid `ID3DBlob` returned by `D3DCompile`.
                let slice = unsafe {
                    std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    )
                };
                String::from_utf8_lossy(slice).trim().to_owned()
            })
            .unwrap_or_default();
        return Err(format!("D3DCompile failed (hr={:?}): {detail}", err.code()));
    }
    code.ok_or_else(|| "D3DCompile returned null bytecode blob".to_owned())
}

fn create_pixel_shader(
    device: &ID3D11Device,
    entry: windows::core::PCSTR,
) -> Result<ID3D11PixelShader, String> {
    let blob = compile_hlsl(LIQUID_SHADER_HLSL, entry, s!("ps_5_0"))?;
    let mut ps_opt: Option<ID3D11PixelShader> = None;
    // SAFETY: `blob` contains valid compiled `ps_5_0` bytecode.
    unsafe {
        let bytecode = std::slice::from_raw_parts(
            blob.GetBufferPointer().cast::<u8>(),
            blob.GetBufferSize(),
        );
        device
            .CreatePixelShader(bytecode, None, Some(&mut ps_opt))
            .map_err(|e| format!("CreatePixelShader failed (hr={:?}): {e}", e.code()))?;
    }
    ps_opt.ok_or_else(|| "CreatePixelShader returned null".to_owned())
}

struct BlurTarget {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

impl BlurTarget {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, EngineFault> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_opt: Option<ID3D11Texture2D> = None;
        // SAFETY: Creating GPU-only BGRA intermediate render target for separable blur pass.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }.map_err(|e| {
            let msg = format!("CreateTexture2D(blur) failed (hr={:?}): {e}", e.code());
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        let tex = tex_opt
            .ok_or_else(|| EngineFault::Transient("CreateTexture2D(blur) returned null".to_owned()))?;

        let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
        // SAFETY: Creating default RTV for `tex`.
        unsafe { device.CreateRenderTargetView(&tex, None, Some(&mut rtv_opt)) }.map_err(|e| {
            let msg = format!("CreateRenderTargetView(blur) failed (hr={:?}): {e}", e.code());
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        let rtv = rtv_opt.ok_or_else(|| {
            EngineFault::Transient("CreateRenderTargetView(blur) returned null".to_owned())
        })?;

        let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: Creating SRV matching `desc`.
        unsafe { device.CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv_opt)) }
            .map_err(|e| {
                let msg = format!(
                    "CreateShaderResourceView(blur) failed (hr={:?}): {e}",
                    e.code()
                );
                if is_device_lost_hr(e.code()) {
                    EngineFault::DeviceLost(msg)
                } else {
                    EngineFault::Transient(msg)
                }
            })?;
        let srv = srv_opt.ok_or_else(|| {
            EngineFault::Transient("CreateShaderResourceView(blur) returned null".to_owned())
        })?;

        Ok(Self {
            _tex: tex,
            rtv,
            srv,
        })
    }
}

struct ActiveDuplication {
    duplication: IDXGIOutputDuplication,
    monitor_rect: RECT,
}

struct GpuLiquidEngine {
    backdrop_hwnd: HWND,
    adapter_luid: LUID,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dxgi_factory: IDXGIFactory2,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    vs: ID3D11VertexShader,
    ps_blur_h: ID3D11PixelShader,
    ps_blur_v: ID3D11PixelShader,
    ps_liquid: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_state: ID3D11BlendState,
    rasterizer_state: ID3D11RasterizerState,

    swapchain: Option<IDXGISwapChain1>,
    rtv: Option<ID3D11RenderTargetView>,
    swap_w: u32,
    swap_h: u32,

    /// Exact `(win_w + 2*pad, win_h + 2*pad)` GPU capture texture and matching separable blur chain.
    src_tex: Option<ID3D11Texture2D>,
    src_srv: Option<ID3D11ShaderResourceView>,
    blur_h: Option<BlurTarget>,
    blur_v: Option<BlurTarget>,
    tex_w: u32,
    tex_h: u32,
    src_origin_x: i32,
    src_origin_y: i32,
    valid_uv_min: [f32; 2],
    valid_uv_max: [f32; 2],
    has_captured_frame: bool,
    has_rendered_frame: bool,
    blur_valid: bool,
    canvas_capture_stale: bool,
    static_refresh_attempted: bool,
    suppress_self_present_echo: bool,
    last_self_present_at: Option<Instant>,
    last_canvas_rect: Option<(i32, i32, i32, i32)>,
    last_shell_rect: Option<(i32, i32, i32, i32)>,

    /// Reusable metadata buffers avoiding per-frame heap allocations during DXGI dirty/move filtering.
    dirty_rects_buf: Vec<RECT>,
    move_rects_buf: Vec<DXGI_OUTDUPL_MOVE_RECT>,

    duplication: Option<ActiveDuplication>,
    dup_backoff: FailureBackoff,
    next_dup_retry_at: Option<Instant>,
}

impl GpuLiquidEngine {
    fn new_for_point(backdrop_hwnd: HWND, center_x: i32, center_y: i32) -> Result<Self, String> {
        let selected = find_adapter_and_output_for_point(center_x, center_y)?;
        let adapter_base: IDXGIAdapter = selected
            .adapter
            .cast()
            .map_err(|e| format!("IDXGIAdapter1::cast(IDXGIAdapter) failed (hr={:?}): {e}", e.code()))?;

        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;
        let feature_levels = [D3D_FEATURE_LEVEL_11_0];
        // SAFETY: Passing explicit physical DXGI adapter with `D3D_DRIVER_TYPE_UNKNOWN` per MSDN
        // so Hybrid GPU / Optimus systems bind to the exact adapter driving the island monitor.
        unsafe {
            D3D11CreateDevice(
                &adapter_base,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        }
        .map_err(|e| format!("D3D11CreateDevice failed (hr={:?}): {e}", e.code()))?;

        let device =
            device_opt.ok_or_else(|| "D3D11CreateDevice returned null device".to_owned())?;
        let context =
            context_opt.ok_or_else(|| "D3D11CreateDevice returned null context".to_owned())?;

        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("QueryInterface IDXGIDevice failed (hr={:?}): {e}", e.code()))?;
        // SAFETY: `selected.adapter` is a valid parented DXGI adapter; `GetParent` returns `IDXGIFactory2`.
        let dxgi_factory: IDXGIFactory2 = unsafe { selected.adapter.GetParent() }.map_err(|e| {
            format!(
                "IDXGIAdapter1::GetParent(IDXGIFactory2) failed (hr={:?}): {e}",
                e.code()
            )
        })?;

        // SAFETY: `dxgi_device` is a valid BGRA-enabled `IDXGIDevice`.
        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device) }
            .map_err(|e| format!("DCompositionCreateDevice failed (hr={:?}): {e}", e.code()))?;
        // SAFETY: `backdrop_hwnd` is our dedicated `WS_EX_NOREDIRECTIONBITMAP` HWND.
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(backdrop_hwnd, true) }
            .map_err(|e| {
                format!(
                    "IDCompositionDevice::CreateTargetForHwnd failed (hr={:?}): {e}",
                    e.code()
                )
            })?;
        // SAFETY: `dcomp_device` is a valid DirectComposition device.
        let dcomp_visual = unsafe { dcomp_device.CreateVisual() }.map_err(|e| {
            format!(
                "IDCompositionDevice::CreateVisual failed (hr={:?}): {e}",
                e.code()
            )
        })?;
        // SAFETY: Binding root visual to target and committing initial empty visual tree.
        unsafe {
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| format!("IDCompositionTarget::SetRoot failed (hr={:?}): {e}", e.code()))?;
            dcomp_device
                .Commit()
                .map_err(|e| format!("IDCompositionDevice::Commit failed (hr={:?}): {e}", e.code()))?;
        }

        let vs_blob = compile_hlsl(LIQUID_SHADER_HLSL, s!("vs_main"), s!("vs_5_0"))?;
        let mut vs_opt: Option<ID3D11VertexShader> = None;
        // SAFETY: `vs_blob` contains valid compiled `vs_5_0` bytecode.
        unsafe {
            let bytecode = std::slice::from_raw_parts(
                vs_blob.GetBufferPointer().cast::<u8>(),
                vs_blob.GetBufferSize(),
            );
            device
                .CreateVertexShader(bytecode, None, Some(&mut vs_opt))
                .map_err(|e| format!("CreateVertexShader failed (hr={:?}): {e}", e.code()))?;
        }
        let vs = vs_opt.ok_or_else(|| "CreateVertexShader returned null".to_owned())?;

        let ps_blur_h = create_pixel_shader(&device, s!("ps_blur_h"))?;
        let ps_blur_v = create_pixel_shader(&device, s!("ps_blur_v"))?;
        let ps_liquid = create_pixel_shader(&device, s!("ps_liquid"))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<LiquidConstants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb_opt: Option<ID3D11Buffer> = None;
        // SAFETY: `cb_desc` is a verified 16-byte-aligned (64-byte) dynamic constant buffer descriptor.
        unsafe {
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cb_opt))
                .map_err(|e| {
                    format!(
                        "CreateBuffer(LiquidConstants) failed (hr={:?}): {e}",
                        e.code()
                    )
                })?;
        }
        let cbuffer = cb_opt.ok_or_else(|| "CreateBuffer returned null".to_owned())?;

        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut samp_opt: Option<ID3D11SamplerState> = None;
        // SAFETY: `samp_desc` is a valid D3D11 linear clamp sampler descriptor.
        unsafe {
            device
                .CreateSamplerState(&samp_desc, Some(&mut samp_opt))
                .map_err(|e| format!("CreateSamplerState failed (hr={:?}): {e}", e.code()))?;
        }
        let sampler = samp_opt.ok_or_else(|| "CreateSamplerState returned null".to_owned())?;

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: FALSE,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut blend_opt: Option<ID3D11BlendState> = None;
        // SAFETY: `blend_desc` writes premultiplied shader output directly into the cleared swapchain.
        unsafe {
            device
                .CreateBlendState(&blend_desc, Some(&mut blend_opt))
                .map_err(|e| format!("CreateBlendState failed (hr={:?}): {e}", e.code()))?;
        }
        let blend_state = blend_opt.ok_or_else(|| "CreateBlendState returned null".to_owned())?;

        let rast_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: FALSE,
            ..Default::default()
        };
        let mut rast_opt: Option<ID3D11RasterizerState> = None;
        // SAFETY: `rast_desc` configures solid cull-none fullscreen triangle rasterization.
        unsafe {
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rast_opt))
                .map_err(|e| format!("CreateRasterizerState failed (hr={:?}): {e}", e.code()))?;
        }
        let rasterizer_state =
            rast_opt.ok_or_else(|| "CreateRasterizerState returned null".to_owned())?;

        // Attach initial Desktop Duplication immediately on the selected output.
        let initial_dup = Self::duplicate_output(&device, &selected.output, selected.monitor_rect).ok();

        Ok(Self {
            backdrop_hwnd,
            adapter_luid: selected.adapter_luid,
            device,
            context,
            dxgi_factory,
            dcomp_device,
            _dcomp_target: dcomp_target,
            dcomp_visual,
            vs,
            ps_blur_h,
            ps_blur_v,
            ps_liquid,
            cbuffer,
            sampler,
            blend_state,
            rasterizer_state,
            swapchain: None,
            rtv: None,
            swap_w: 0,
            swap_h: 0,
            src_tex: None,
            src_srv: None,
            blur_h: None,
            blur_v: None,
            tex_w: 0,
            tex_h: 0,
            src_origin_x: 0,
            src_origin_y: 0,
            valid_uv_min: [0.0, 0.0],
            valid_uv_max: [1.0, 1.0],
            has_captured_frame: false,
            has_rendered_frame: false,
            blur_valid: false,
            canvas_capture_stale: false,
            static_refresh_attempted: false,
            suppress_self_present_echo: false,
            last_self_present_at: None,
            last_canvas_rect: None,
            last_shell_rect: None,
            dirty_rects_buf: Vec::with_capacity(32),
            move_rects_buf: Vec::with_capacity(16),
            duplication: initial_dup,
            dup_backoff: FailureBackoff::new(),
            next_dup_retry_at: None,
        })
    }

    fn duplicate_output(
        device: &ID3D11Device,
        output: &IDXGIOutput,
        monitor_rect: RECT,
    ) -> Result<ActiveDuplication, EngineFault> {
        let output1: IDXGIOutput1 = output.cast().map_err(|e| {
            EngineFault::Transient(format!(
                "QueryInterface IDXGIOutput1 failed (hr={:?}): {e}",
                e.code()
            ))
        })?;
        // SAFETY: Duplicating `output` onto our `ID3D11Device` created on the same adapter.
        let duplication = unsafe { output1.DuplicateOutput(device) }.map_err(|e| {
            let msg = format!("IDXGIOutput1::DuplicateOutput failed (hr={:?}): {e}", e.code());
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        Ok(ActiveDuplication {
            duplication,
            monitor_rect,
        })
    }

    fn clear_pipeline_bindings(&self) {
        let empty_srvs: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
        // SAFETY: Clearing SRV and RTV bindings prevents any D3D11 RTV/SRV simultaneous hazard.
        unsafe {
            self.context.PSSetShaderResources(0, Some(&empty_srvs));
            self.context.OMSetRenderTargets(None, None);
        }
    }

    fn ensure_swapchain(&mut self, width: u32, height: u32) -> Result<bool, EngineFault> {
        let w = width.max(1);
        let h = height.max(1);
        if self.swapchain.is_some() && self.swap_w == w && self.swap_h == h {
            return Ok(false);
        }

        if let Some(sc) = self.swapchain.as_ref() {
            self.clear_pipeline_bindings();
            self.rtv = None;
            // SAFETY: `sc` is a valid composition swapchain with zero held backbuffer references.
            unsafe {
                sc.ResizeBuffers(
                    2,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
            }
            .map_err(|e| {
                let msg = format!(
                    "IDXGISwapChain1::ResizeBuffers({w}x{h}) failed (hr={:?}): {e}",
                    e.code()
                );
                if is_device_lost_hr(e.code()) {
                    EngineFault::DeviceLost(msg)
                } else {
                    EngineFault::Transient(msg)
                }
            })?;
            self.rtv = Some(Self::create_rtv(&self.device, sc)?);
            self.swap_w = w;
            self.swap_h = h;
            return Ok(true);
        }

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: FALSE,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        // SAFETY: Creates a premultiplied-alpha flip-sequential composition swapchain bound to `dcomp_visual`.
        let sc = unsafe {
            self.dxgi_factory
                .CreateSwapChainForComposition(&self.device, &desc, None)
        }
        .map_err(|e| {
            let msg = format!(
                "CreateSwapChainForComposition failed (hr={:?}): {e}",
                e.code()
            );
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        let rtv = Self::create_rtv(&self.device, &sc)?;
        // SAFETY: Attaching swapchain to DirectComposition visual and committing visual tree.
        unsafe {
            self.dcomp_visual.SetContent(&sc).map_err(|e| {
                EngineFault::Transient(format!(
                    "IDCompositionVisual::SetContent failed (hr={:?}): {e}",
                    e.code()
                ))
            })?;
            self.dcomp_device.Commit().map_err(|e| {
                EngineFault::Transient(format!(
                    "IDCompositionDevice::Commit failed (hr={:?}): {e}",
                    e.code()
                ))
            })?;
        }
        self.swapchain = Some(sc);
        self.rtv = Some(rtv);
        self.swap_w = w;
        self.swap_h = h;
        Ok(true)
    }

    fn create_rtv(
        device: &ID3D11Device,
        swapchain: &IDXGISwapChain1,
    ) -> Result<ID3D11RenderTargetView, EngineFault> {
        // SAFETY: Backbuffer 0 of a valid swapchain is an `ID3D11Texture2D`.
        let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0) }.map_err(|e| {
            let msg = format!("IDXGISwapChain1::GetBuffer(0) failed (hr={:?}): {e}", e.code());
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
        // SAFETY: Creating default render target view for the BGRA swapchain backbuffer.
        unsafe { device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv_opt)) }.map_err(
            |e| {
                let msg = format!("CreateRenderTargetView failed (hr={:?}): {e}", e.code());
                if is_device_lost_hr(e.code()) {
                    EngineFault::DeviceLost(msg)
                } else {
                    EngineFault::Transient(msg)
                }
            },
        )?;
        rtv_opt.ok_or_else(|| {
            EngineFault::Transient("CreateRenderTargetView returned null".to_owned())
        })
    }

    fn ensure_src_and_blur_textures(
        &mut self,
        win_w: i32,
        win_h: i32,
    ) -> Result<bool, EngineFault> {
        let target_w = win_w.max(1).saturating_add(CAPTURE_PAD_PX * 2) as u32;
        let target_h = win_h.max(1).saturating_add(CAPTURE_PAD_PX * 2) as u32;
        if self.src_tex.is_some()
            && self.blur_h.is_some()
            && self.blur_v.is_some()
            && self.tex_w == target_w
            && self.tex_h == target_h
        {
            return Ok(false);
        }

        self.clear_pipeline_bindings();
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: target_w,
            Height: target_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_opt: Option<ID3D11Texture2D> = None;
        // SAFETY: Creating GPU-only texture matching exact `(win_w + 2*pad, win_h + 2*pad)` dimensions.
        unsafe { self.device.CreateTexture2D(&tex_desc, None, Some(&mut tex_opt)) }.map_err(
            |e| {
                let msg = format!("CreateTexture2D(src_tex) failed (hr={:?}): {e}", e.code());
                if is_device_lost_hr(e.code()) {
                    EngineFault::DeviceLost(msg)
                } else {
                    EngineFault::Transient(msg)
                }
            },
        )?;
        let tex = tex_opt
            .ok_or_else(|| EngineFault::Transient("CreateTexture2D(src_tex) returned null".to_owned()))?;

        let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: Creating SRV matching `tex_desc`.
        unsafe {
            self.device
                .CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv_opt))
        }
        .map_err(|e| {
            let msg = format!(
                "CreateShaderResourceView(src_tex) failed (hr={:?}): {e}",
                e.code()
            );
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        let srv = srv_opt.ok_or_else(|| {
            EngineFault::Transient("CreateShaderResourceView(src_tex) returned null".to_owned())
        })?;

        let blur_h = BlurTarget::new(&self.device, target_w, target_h)?;
        let blur_v = BlurTarget::new(&self.device, target_w, target_h)?;

        self.src_tex = Some(tex);
        self.src_srv = Some(srv);
        self.blur_h = Some(blur_h);
        self.blur_v = Some(blur_v);
        self.tex_w = target_w;
        self.tex_h = target_h;
        self.has_captured_frame = false;
        self.has_rendered_frame = false;
        self.blur_valid = false;
        Ok(true)
    }

    fn ensure_duplication(&mut self, center_x: i32, center_y: i32) -> Result<bool, EngineFault> {
        if let Some(active) = self.duplication.as_ref() {
            let r = active.monitor_rect;
            if center_x >= r.left && center_x < r.right && center_y >= r.top && center_y < r.bottom
            {
                return Ok(true);
            }
            self.duplication = None;
            self.has_captured_frame = false;
            self.has_rendered_frame = false;
            self.blur_valid = false;
        }

        if let Some(retry_at) = self.next_dup_retry_at {
            if Instant::now() < retry_at {
                return Ok(false);
            }
        }

        let selected = match find_adapter_and_output_for_point(center_x, center_y) {
            Ok(s) => s,
            Err(err) => {
                let delay = self.dup_backoff.next_delay("find_adapter", &err);
                self.next_dup_retry_at = Some(Instant::now() + delay);
                return Ok(false);
            }
        };

        // Hybrid GPU / Optimus: if the island moved onto a display driven by a different GPU
        // adapter, signal the render thread to rebuild the D3D11 device on that adapter.
        if selected.adapter_luid != self.adapter_luid {
            return Err(EngineFault::AdapterChanged);
        }

        match Self::duplicate_output(&self.device, &selected.output, selected.monitor_rect) {
            Ok(active) => {
                debug!(
                    left = active.monitor_rect.left,
                    top = active.monitor_rect.top,
                    right = active.monitor_rect.right,
                    bottom = active.monitor_rect.bottom,
                    "DXGI Desktop Duplication attached for Liquid Glass"
                );
                self.duplication = Some(active);
                self.has_rendered_frame = false;
                self.dup_backoff.reset();
                self.next_dup_retry_at = None;
                Ok(true)
            }
            Err(EngineFault::DeviceLost(msg)) => Err(EngineFault::DeviceLost(msg)),
            Err(EngineFault::AdapterChanged) => Err(EngineFault::AdapterChanged),
            Err(EngineFault::Transient(msg)) => {
                let delay = self.dup_backoff.next_delay("DuplicateOutput", &msg);
                self.next_dup_retry_at = Some(Instant::now() + delay);
                Ok(false)
            }
        }
    }

    /// Reads DXGI move rects into the reusable `move_buf`, resizing and retrying once on
    /// `DXGI_ERROR_MORE_DATA` so undersized buffers never cause spurious fallback draws.
    fn read_frame_move_rects(
        duplication: &IDXGIOutputDuplication,
        total_meta: usize,
        move_buf: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
    ) -> Result<usize, HRESULT> {
        let elem_size = size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let initial_needed = (total_meta / elem_size + 1).max(1);
        if move_buf.len() < initial_needed {
            move_buf.resize(initial_needed, DXGI_OUTDUPL_MOVE_RECT::default());
        }

        for _ in 0..2 {
            let buf_bytes =
                u32::try_from(move_buf.len().saturating_mul(elem_size)).unwrap_or(u32::MAX);
            let mut bytes_req: u32 = 0;
            // SAFETY: `move_buf` is a valid writable `DXGI_OUTDUPL_MOVE_RECT` buffer of
            // `buf_bytes` bytes, and `duplication` currently holds an acquired desktop frame.
            let res = unsafe {
                duplication.GetFrameMoveRects(buf_bytes, move_buf.as_mut_ptr(), &mut bytes_req)
            };
            match res {
                Ok(()) => {
                    return Ok(((bytes_req as usize) / elem_size).min(move_buf.len()));
                }
                Err(err) if err.code() == DXGI_ERROR_MORE_DATA && bytes_req > 0 => {
                    let needed = (bytes_req as usize).div_ceil(elem_size).max(1);
                    move_buf.resize(needed, DXGI_OUTDUPL_MOVE_RECT::default());
                }
                Err(err) => return Err(err.code()),
            }
        }
        Err(DXGI_ERROR_MORE_DATA)
    }

    /// Reads DXGI dirty rects into the reusable `dirty_buf`, resizing and retrying once on
    /// `DXGI_ERROR_MORE_DATA` so undersized buffers never cause spurious fallback draws.
    fn read_frame_dirty_rects(
        duplication: &IDXGIOutputDuplication,
        total_meta: usize,
        dirty_buf: &mut Vec<RECT>,
    ) -> Result<usize, HRESULT> {
        let elem_size = size_of::<RECT>();
        let initial_needed = (total_meta / elem_size + 1).max(1);
        if dirty_buf.len() < initial_needed {
            dirty_buf.resize(initial_needed, RECT::default());
        }

        for _ in 0..2 {
            let buf_bytes =
                u32::try_from(dirty_buf.len().saturating_mul(elem_size)).unwrap_or(u32::MAX);
            let mut bytes_req: u32 = 0;
            // SAFETY: `dirty_buf` is a valid writable `RECT` buffer of `buf_bytes` bytes, and
            // `duplication` currently holds an acquired desktop frame.
            let res = unsafe {
                duplication.GetFrameDirtyRects(buf_bytes, dirty_buf.as_mut_ptr(), &mut bytes_req)
            };
            match res {
                Ok(()) => {
                    return Ok(((bytes_req as usize) / elem_size).min(dirty_buf.len()));
                }
                Err(err) if err.code() == DXGI_ERROR_MORE_DATA && bytes_req > 0 => {
                    let needed = (bytes_req as usize).div_ceil(elem_size).max(1);
                    dirty_buf.resize(needed, RECT::default());
                }
                Err(err) => return Err(err.code()),
            }
        }
        Err(DXGI_ERROR_MORE_DATA)
    }

    /// Queries DXGI dirty & move rect metadata into reusable buffers and classifies whether any
    /// desktop update intersects the island's padded capture area in monitor-local coordinates.
    fn inspect_frame_metadata(
        duplication: &IDXGIOutputDuplication,
        frame_info: &DXGI_OUTDUPL_FRAME_INFO,
        target_local: RECT,
        self_echo_bounds: RECT,
        dirty_buf: &mut Vec<RECT>,
        move_buf: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
    ) -> MetadataHit {
        let total_meta = frame_info.TotalMetadataBufferSize as usize;
        if total_meta == 0 {
            // Zero dirty rects & zero move rects (pointer-only update or `WDA_EXCLUDEFROMCAPTURE`
            // self-present DWM composition event where no captured desktop pixel changed).
            return MetadataHit::NoIntersection;
        }

        let Ok(move_count) = Self::read_frame_move_rects(duplication, total_meta, move_buf) else {
            return MetadataHit::ExternalIntersection;
        };
        let Ok(dirty_count) = Self::read_frame_dirty_rects(duplication, total_meta, dirty_buf)
        else {
            return MetadataHit::ExternalIntersection;
        };

        if move_count == 0 && dirty_count == 0 {
            return MetadataHit::NoIntersection;
        }

        classify_metadata_intersection(
            target_local,
            self_echo_bounds,
            &dirty_buf[..dirty_count],
            &move_buf[..move_count],
        )
    }

    /// Blocks up to `timeout_ms` inside DXGI `AcquireNextFrame` (zero `DwmFlush` idle spin),
    /// filters out non-intersecting desktop dirty/move updates with zero heap allocations, and
    /// copies strictly the fixed overlay canvas's `(canvas_x - pad, canvas_y - pad, canvas_w + 2*pad,
    /// canvas_h + 2*pad)` region directly into `self.src_tex` via `CopySubresourceRegion`.
    fn capture_island_region(
        &mut self,
        snap: &RenderTargetState,
        timeout_ms: u32,
        force_update: bool,
    ) -> CaptureOutcome {
        let center_x = snap.canvas_x.saturating_add(snap.canvas_w / 2);
        let center_y = snap.canvas_y.saturating_add(snap.canvas_h / 2);
        match self.ensure_duplication(center_x, center_y) {
            Ok(true) => {}
            Ok(false) => return CaptureOutcome::Unchanged,
            Err(EngineFault::DeviceLost(msg)) => return CaptureOutcome::DeviceLost(msg),
            Err(EngineFault::AdapterChanged) => return CaptureOutcome::AdapterChanged,
            Err(EngineFault::Transient(_)) => return CaptureOutcome::DuplicationLost,
        }

        let Some(active) = self.duplication.as_ref() else {
            return CaptureOutcome::Unchanged;
        };
        let monitor_rect = active.monitor_rect;

        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource_opt = None;
        // SAFETY: Acquiring desktop surface handle from valid `IDXGIOutputDuplication`.
        let acquire_res = unsafe {
            active
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource_opt)
        };

        match acquire_res {
            Ok(()) => {
                let mut copied = false;
                let can_filter_metadata =
                    self.has_rendered_frame && self.has_captured_frame && !force_update;
                let should_copy = if !can_filter_metadata {
                    true
                } else {
                    let shell_target_local = island_capture_rect_in_output(
                        snap.shell_x,
                        snap.shell_y,
                        snap.shell_w,
                        snap.shell_h,
                        CAPTURE_PAD_PX,
                        monitor_rect.left,
                        monitor_rect.top,
                    );
                    let canvas_target_local = island_capture_rect_in_output(
                        snap.canvas_x,
                        snap.canvas_y,
                        snap.canvas_w,
                        snap.canvas_h,
                        CAPTURE_PAD_PX,
                        monitor_rect.left,
                        monitor_rect.top,
                    );
                    let self_echo_bounds = island_capture_rect_in_output(
                        snap.canvas_x,
                        snap.canvas_y,
                        snap.canvas_w,
                        snap.canvas_h,
                        SELF_ECHO_MARGIN_PX,
                        monitor_rect.left,
                        monitor_rect.top,
                    );
                    match Self::inspect_frame_metadata(
                        &active.duplication,
                        &frame_info,
                        shell_target_local,
                        self_echo_bounds,
                        &mut self.dirty_rects_buf,
                        &mut self.move_rects_buf,
                    ) {
                        MetadataHit::NoIntersection => {
                            // Zero GPU work while collapsed, but remember if an external desktop
                            // update touched the expanded canvas area so the next hover refreshes.
                            if frame_info.TotalMetadataBufferSize > 0
                                && classify_metadata_intersection(
                                    canvas_target_local,
                                    self_echo_bounds,
                                    &self.dirty_rects_buf,
                                    &self.move_rects_buf,
                                ) == MetadataHit::ExternalIntersection
                            {
                                self.canvas_capture_stale = true;
                            }
                            false
                        }
                        MetadataHit::SelfBoundsOnly => {
                            let is_recent_self_echo = self.suppress_self_present_echo
                                && self
                                    .last_self_present_at
                                    .is_some_and(|t| t.elapsed() <= SELF_PRESENT_ECHO_WINDOW);
                            if is_recent_self_echo {
                                self.suppress_self_present_echo = false;
                                false
                            } else {
                                true
                            }
                        }
                        MetadataHit::ExternalIntersection => true,
                    }
                };

                if should_copy {
                    if let (Some(res), Some(dst_tex)) =
                        (resource_opt.as_ref(), self.src_tex.as_ref())
                    {
                        if let Ok(src_desktop) = res.cast::<ID3D11Texture2D>() {
                            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                            // SAFETY: Reading texture dimensions from acquired DXGI desktop texture.
                            unsafe { src_desktop.GetDesc(&mut src_desc) };

                            let origin_x = snap.canvas_x.saturating_sub(CAPTURE_PAD_PX);
                            let origin_y = snap.canvas_y.saturating_sub(CAPTURE_PAD_PX);
                            self.src_origin_x = origin_x;
                            self.src_origin_y = origin_y;

                            let src_w = src_desc.Width as i32;
                            let src_h = src_desc.Height as i32;
                            let local_left = origin_x.saturating_sub(monitor_rect.left);
                            let local_top = origin_y.saturating_sub(monitor_rect.top);
                            let local_right = local_left.saturating_add(self.tex_w as i32);
                            let local_bottom = local_top.saturating_add(self.tex_h as i32);

                            let clamped_left = local_left.clamp(0, src_w);
                            let clamped_top = local_top.clamp(0, src_h);
                            let clamped_right = local_right.clamp(0, src_w);
                            let clamped_bottom = local_bottom.clamp(0, src_h);

                            if clamped_right > clamped_left && clamped_bottom > clamped_top {
                                // Preserve exact 1:1 coordinate anchoring inside `src_tex`: when
                                // `local_top < 0` (Notch at `y = 0`), desktop row 0 lands at
                                // `dst_y = +24` so `src_offset` never shifts or stretches.
                                let dst_x = (clamped_left - local_left).max(0) as u32;
                                let dst_y = (clamped_top - local_top).max(0) as u32;

                                let max_copy_w = self.tex_w.saturating_sub(dst_x);
                                let max_copy_h = self.tex_h.saturating_sub(dst_y);
                                let actual_w =
                                    ((clamped_right - clamped_left) as u32).min(max_copy_w);
                                let actual_h =
                                    ((clamped_bottom - clamped_top) as u32).min(max_copy_h);

                                if actual_w > 0 && actual_h > 0 {
                                    let src_box = D3D11_BOX {
                                        left: clamped_left as u32,
                                        top: clamped_top as u32,
                                        front: 0,
                                        right: (clamped_left as u32).saturating_add(actual_w),
                                        bottom: (clamped_top as u32).saturating_add(actual_h),
                                        back: 1,
                                    };
                                    // SAFETY: Both `src_box` and `(dst_x, dst_y)` are strictly
                                    // bounds-clamped to `src_desc` and `(tex_w, tex_h)`.
                                    unsafe {
                                        self.context.CopySubresourceRegion(
                                            dst_tex,
                                            0,
                                            dst_x,
                                            dst_y,
                                            0,
                                            &src_desktop,
                                            0,
                                            Some(&src_box),
                                        );
                                    }

                                    let cw = (self.tex_w.max(1)) as f32;
                                    let ch = (self.tex_h.max(1)) as f32;
                                    let min_u = (((dst_x as f32) + 0.5) / cw).clamp(0.0, 1.0);
                                    let min_v = (((dst_y as f32) + 0.5) / ch).clamp(0.0, 1.0);
                                    let max_u = ((((dst_x + actual_w) as f32) - 0.5) / cw)
                                        .clamp(min_u, 1.0);
                                    let max_v = ((((dst_y + actual_h) as f32) - 0.5) / ch)
                                        .clamp(min_v, 1.0);
                                    self.valid_uv_min = [min_u, min_v];
                                    self.valid_uv_max = [max_u, max_v];
                                    self.has_captured_frame = true;
                                    self.canvas_capture_stale = false;
                                    self.blur_valid = false;
                                    copied = true;
                                }
                            }
                        }
                    }
                }

                drop(resource_opt);
                // SAFETY: Paired with the successful `AcquireNextFrame` call above.
                let _ = unsafe { active.duplication.ReleaseFrame() };
                self.dup_backoff.reset();
                if copied {
                    CaptureOutcome::Updated
                } else {
                    CaptureOutcome::Unchanged
                }
            }
            Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => CaptureOutcome::Unchanged,
            Err(err) if is_device_lost_hr(err.code()) => CaptureOutcome::DeviceLost(format!(
                "AcquireNextFrame device lost (hr={:?}): {err}",
                err.code()
            )),
            Err(err)
                if err.code() == DXGI_ERROR_ACCESS_LOST
                    || err.code() == DXGI_ERROR_SESSION_DISCONNECTED
                    || err.code() == E_ACCESSDENIED =>
            {
                let msg = format!("AcquireNextFrame access lost (hr={:?}): {err}", err.code());
                self.duplication = None;
                let delay = self.dup_backoff.next_delay("AcquireNextFrame", &msg);
                self.next_dup_retry_at = Some(Instant::now() + delay);
                CaptureOutcome::DuplicationLost
            }
            Err(err) => {
                let msg = format!("AcquireNextFrame error (hr={:?}): {err}", err.code());
                self.duplication = None;
                let delay = self.dup_backoff.next_delay("AcquireNextFrame", &msg);
                self.next_dup_retry_at = Some(Instant::now() + delay);
                CaptureOutcome::DuplicationLost
            }
        }
    }

    fn upload_constants(&self, snap: &RenderTargetState) -> Result<(), EngineFault> {
        let constants = LiquidConstants {
            rect_size: [snap.shell_w.max(1) as f32, snap.shell_h.max(1) as f32],
            pad: CAPTURE_PAD_PX as f32,
            corner_radius: snap.corner_radius.max(0.0),
            is_notch: u32::from(snap.is_notch),
            ear_radius: if snap.is_notch {
                snap.ear_radius.max(0.0)
            } else {
                0.0
            },
            tex_size: [self.tex_w.max(1) as f32, self.tex_h.max(1) as f32],
            src_offset: [
                (snap.canvas_x - self.src_origin_x) as f32,
                (snap.canvas_y - self.src_origin_y) as f32,
            ],
            uv_min: self.valid_uv_min,
            uv_max: self.valid_uv_max,
            transparency: snap.transparency.clamp(0.0, 1.0),
            _pad0: 0.0,
            shell_origin: [
                (snap.shell_x - snap.canvas_x) as f32,
                (snap.shell_y - snap.canvas_y) as f32,
            ],
            _pad1: [0.0, 0.0],
        };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: Mapping dynamic constant buffer with `WRITE_DISCARD` and copying `LiquidConstants`.
        unsafe {
            self.context
                .Map(&self.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
        }
        .map_err(|e| {
            let msg = format!(
                "ID3D11DeviceContext::Map(LiquidConstants) failed (hr={:?}): {e}",
                e.code()
            );
            if is_device_lost_hr(e.code()) {
                EngineFault::DeviceLost(msg)
            } else {
                EngineFault::Transient(msg)
            }
        })?;
        // SAFETY: `mapped.pData` is valid for `size_of::<LiquidConstants>()` bytes until `Unmap`.
        unsafe {
            if !mapped.pData.is_null() {
                std::ptr::copy_nonoverlapping(
                    &constants as *const LiquidConstants,
                    mapped.pData.cast::<LiquidConstants>(),
                    1,
                );
            }
            self.context.Unmap(&self.cbuffer, 0);
        }
        Ok(())
    }

    fn run_separable_blur_passes(&mut self) {
        let (Some(src_srv), Some(blur_h), Some(blur_v)) = (
            self.src_srv.as_ref(),
            self.blur_h.as_ref(),
            self.blur_v.as_ref(),
        ) else {
            return;
        };

        let blur_vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.tex_w.max(1) as f32,
            Height: self.tex_h.max(1) as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let cbs = [Some(self.cbuffer.clone())];
        let samplers = [Some(self.sampler.clone())];

        // Pass 1: Horizontal 13-tap Gaussian (`src_srv` -> `blur_h.rtv`).
        self.clear_pipeline_bindings();
        let h_rtvs = [Some(blur_h.rtv.clone())];
        let h_srvs = [Some(src_srv.clone())];
        // SAFETY: All SRV/RTV slots were cleared above; no resource is simultaneously bound as RTV and SRV.
        unsafe {
            self.context.OMSetRenderTargets(Some(&h_rtvs), None);
            self.context
                .OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
            self.context.RSSetState(&self.rasterizer_state);
            self.context.RSSetViewports(Some(&[blur_vp]));
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.IASetInputLayout(None);
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetShader(&self.ps_blur_h, None);
            self.context.PSSetConstantBuffers(0, Some(&cbs));
            self.context.PSSetShaderResources(0, Some(&h_srvs));
            self.context.PSSetSamplers(0, Some(&samplers));
            self.context.Draw(3, 0);
        }

        // Pass 2: Vertical 13-tap Gaussian (`blur_h.srv` -> `blur_v.rtv`).
        self.clear_pipeline_bindings();
        let v_rtvs = [Some(blur_v.rtv.clone())];
        let v_srvs = [Some(blur_h.srv.clone())];
        // SAFETY: `blur_h.rtv` was unbound by `clear_pipeline_bindings()` before binding `blur_h.srv`.
        unsafe {
            self.context.OMSetRenderTargets(Some(&v_rtvs), None);
            self.context.PSSetShader(&self.ps_blur_v, None);
            self.context.PSSetShaderResources(0, Some(&v_srvs));
            self.context.Draw(3, 0);
        }

        self.clear_pipeline_bindings();
        self.blur_valid = true;
    }

    fn render_and_present(&mut self, snap: &RenderTargetState) -> Result<(), EngineFault> {
        self.upload_constants(snap)?;

        if !self.blur_valid {
            self.run_separable_blur_passes();
        }

        let (Some(swapchain), Some(rtv), Some(blur_v), Some(src_srv)) = (
            self.swapchain.as_ref(),
            self.rtv.as_ref(),
            self.blur_v.as_ref(),
            self.src_srv.as_ref(),
        ) else {
            return Ok(());
        };

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.swap_w as f32,
            Height: self.swap_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        // Pass 3: Single-rim optical Liquid Glass composite (`blur_v.srv` + `src_srv` -> SwapChain RTV).
        self.clear_pipeline_bindings();
        let rtvs = [Some(rtv.clone())];
        let cbs = [Some(self.cbuffer.clone())];
        let srvs = [Some(blur_v.srv.clone()), Some(src_srv.clone())];
        let samplers = [Some(self.sampler.clone())];

        // SAFETY: All pipeline resources are owned by `self.device`; prior SRVs/RTVs were cleared.
        unsafe {
            self.context
                .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0]);
            self.context.OMSetRenderTargets(Some(&rtvs), None);
            self.context
                .OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
            self.context.RSSetState(&self.rasterizer_state);
            self.context.RSSetViewports(Some(&[viewport]));
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.IASetInputLayout(None);
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetShader(&self.ps_liquid, None);
            self.context.PSSetConstantBuffers(0, Some(&cbs));
            self.context.PSSetShaderResources(0, Some(&srvs));
            self.context.PSSetSamplers(0, Some(&samplers));
            self.context.Draw(3, 0);
        }
        self.clear_pipeline_bindings();

        // SAFETY: Presenting to DirectComposition composition swapchain without blocking.
        let hr = unsafe { swapchain.Present(0, DXGI_PRESENT(0)) };
        if is_device_lost_hr(hr) {
            return Err(EngineFault::DeviceLost(format!(
                "IDXGISwapChain1::Present device lost (hr={hr:?})"
            )));
        }
        if hr.is_err() {
            debug!(hresult = ?hr, "IDXGISwapChain1::Present returned non-fatal HRESULT");
        } else {
            self.suppress_self_present_echo = true;
            self.last_self_present_at = Some(Instant::now());
        }
        Ok(())
    }

    fn release_capture_resources(&mut self) {
        self.clear_pipeline_bindings();
        self.duplication = None;
        self.next_dup_retry_at = None;
        self.blur_h = None;
        self.blur_v = None;
        self.src_srv = None;
        self.src_tex = None;
        self.tex_w = 0;
        self.tex_h = 0;
        self.has_captured_frame = false;
        self.has_rendered_frame = false;
        self.blur_valid = false;
        self.canvas_capture_stale = false;
        self.static_refresh_attempted = false;
        self.suppress_self_present_echo = false;
        self.last_self_present_at = None;
        self.last_canvas_rect = None;
        self.last_shell_rect = None;
    }

    fn teardown(&mut self) {
        self.release_capture_resources();
        // SAFETY: Detach swapchain from DirectComposition visual and commit before drop.
        unsafe {
            let _ = self.dcomp_visual.SetContent(None);
            let _ = self.dcomp_device.Commit();
        }
        self.rtv = None;
        self.swapchain = None;
        let _ = self.backdrop_hwnd;
    }
}

fn render_thread_main(hwnd_raw: isize, shared: Arc<SharedRenderSync>) {
    let backdrop_hwnd = HWND(hwnd_raw as *mut c_void);
    let mut engine: Option<GpuLiquidEngine> = None;
    let mut device_backoff = FailureBackoff::new();
    let mut burst_until = Instant::now();

    loop {
        let mut snap = {
            let mut guard = lock_unpoisoned(&shared.state);
            if !guard.visible && !guard.shutdown {
                drop(guard);
                if let Some(eng) = engine.as_mut() {
                    eng.release_capture_resources();
                }
                let mut guard = lock_unpoisoned(&shared.state);
                while !guard.shutdown && !guard.visible {
                    guard = wait_unpoisoned(&shared.cv, guard);
                }
                if guard.shutdown {
                    break;
                }
                let s = guard.clone();
                guard.dirty = false;
                s
            } else {
                if guard.shutdown {
                    break;
                }
                let s = guard.clone();
                guard.dirty = false;
                s
            }
        };

        let center_x = snap.canvas_x.saturating_add(snap.canvas_w / 2);
        let center_y = snap.canvas_y.saturating_add(snap.canvas_h / 2);

        // Lazily create (or rebuild after DEVICE_REMOVED / adapter switch) the D3D11 engine on
        // the exact physical DXGI adapter driving the active island monitor.
        if engine.is_none() {
            match GpuLiquidEngine::new_for_point(backdrop_hwnd, center_x, center_y) {
                Ok(created) => {
                    device_backoff.reset();
                    engine = Some(created);
                    burst_until = Instant::now() + ACTIVE_BURST_WINDOW;
                }
                Err(err) => {
                    let delay = device_backoff.next_delay("GpuLiquidEngine::new_for_point", &err);
                    sleep_interruptible(&shared, delay);
                    continue;
                }
            }
        }

        let Some(eng) = engine.as_mut() else {
            continue;
        };

        // Fixed overlay canvas swapchain & textures: allocated ONCE per monitor/DPI, NEVER resized on hover!
        let resized = match eng
            .ensure_swapchain(snap.canvas_w.max(1) as u32, snap.canvas_h.max(1) as u32)
        {
            Ok(changed) => changed,
            Err(EngineFault::DeviceLost(msg)) => {
                let delay = device_backoff.next_delay("ensure_swapchain", &msg);
                shared.notify_device_lost("liquid-swapchain-device-lost");
                eng.teardown();
                engine = None;
                sleep_interruptible(&shared, delay);
                continue;
            }
            Err(EngineFault::AdapterChanged) => {
                eng.teardown();
                engine = None;
                continue;
            }
            Err(EngineFault::Transient(msg)) => {
                let delay = device_backoff.next_delay("ensure_swapchain", &msg);
                sleep_interruptible(&shared, delay);
                continue;
            }
        };

        let tex_reset = match eng.ensure_src_and_blur_textures(snap.canvas_w, snap.canvas_h) {
            Ok(changed) => changed,
            Err(EngineFault::DeviceLost(msg)) => {
                let delay = device_backoff.next_delay("ensure_src_and_blur_textures", &msg);
                shared.notify_device_lost("liquid-texture-device-lost");
                eng.teardown();
                engine = None;
                sleep_interruptible(&shared, delay);
                continue;
            }
            Err(EngineFault::AdapterChanged) => {
                eng.teardown();
                engine = None;
                continue;
            }
            Err(EngineFault::Transient(msg)) => {
                let delay = device_backoff.next_delay("ensure_src_and_blur_textures", &msg);
                sleep_interruptible(&shared, delay);
                continue;
            }
        };

        let current_canvas = (snap.canvas_x, snap.canvas_y, snap.canvas_w, snap.canvas_h);
        let current_shell = (snap.shell_x, snap.shell_y, snap.shell_w, snap.shell_h);
        let canvas_changed = eng.last_canvas_rect != Some(current_canvas);
        let shell_changed = eng.last_shell_rect != Some(current_shell);
        if resized || tex_reset || canvas_changed || shell_changed || snap.dirty {
            burst_until = Instant::now() + ACTIVE_BURST_WINDOW;
        }

        // Only invalidate the full canvas texture when the monitor/canvas itself moved or resized.
        // Hover expand/collapse (`shell_changed` only) reuses the warm swapchain + blur textures
        // in <0.3 ms with ZERO ResizeBuffers and ZERO DuplicateOutput teardown!
        let mut need_stale_refresh = false;
        if canvas_changed || tex_reset {
            eng.has_captured_frame = false;
            eng.has_rendered_frame = false;
            eng.blur_valid = false;
            eng.canvas_capture_stale = false;
            eng.static_refresh_attempted = false;
            eng.suppress_self_present_echo = false;
        } else if shell_changed || snap.dirty {
            eng.has_rendered_frame = false;
            eng.suppress_self_present_echo = false;
            if shell_changed && eng.canvas_capture_stale {
                need_stale_refresh = true;
            }
        }

        let force_capture = resized || tex_reset || canvas_changed || need_stale_refresh;
        let acquire_timeout_ms = if (shell_changed || snap.dirty)
            && eng.has_captured_frame
            && !force_capture
        {
            // Fast-path hover/slider update: non-blocking check so the shell redraws immediately.
            0
        } else if Instant::now() < burst_until {
            ACQUIRE_ACTIVE_TIMEOUT_MS
        } else {
            ACQUIRE_IDLE_TIMEOUT_MS
        };

        let mut desktop_updated =
            match eng.capture_island_region(&snap, acquire_timeout_ms, force_capture) {
                CaptureOutcome::Updated => {
                    eng.static_refresh_attempted = false;
                    burst_until = Instant::now() + ACTIVE_BURST_WINDOW;
                    true
                }
                CaptureOutcome::Unchanged => false,
                CaptureOutcome::DuplicationLost => {
                    eng.has_rendered_frame = false;
                    eng.static_refresh_attempted = false;
                    sleep_interruptible(&shared, Duration::from_millis(BACKOFF_INITIAL_MS));
                    continue;
                }
                CaptureOutcome::DeviceLost(msg) => {
                    let delay = device_backoff.next_delay("capture_island_region", &msg);
                    shared.notify_device_lost("liquid-capture-device-lost");
                    eng.teardown();
                    engine = None;
                    sleep_interruptible(&shared, delay);
                    continue;
                }
                CaptureOutcome::AdapterChanged => {
                    debug!("Island moved to display on another GPU adapter; rebuilding D3D11 engine");
                    eng.teardown();
                    engine = None;
                    continue;
                }
            };

        // On static desktop after initial canvas creation/move, refresh duplication at most once
        // to pull the current desktop pixels immediately (zero black frame, zero retry spin).
        if !desktop_updated
            && !eng.has_captured_frame
            && !eng.static_refresh_attempted
            && eng.duplication.is_some()
        {
            eng.static_refresh_attempted = true;
            eng.duplication = None;
            eng.has_rendered_frame = false;
            if let CaptureOutcome::Updated =
                eng.capture_island_region(&snap, ACQUIRE_ACTIVE_TIMEOUT_MS, true)
            {
                desktop_updated = true;
            }
        }

        // Re-check whether slider transparency or shell geometry became dirty while waiting in DXGI.
        let became_dirty = {
            let mut guard = lock_unpoisoned(&shared.state);
            if guard.shutdown || !guard.visible {
                continue;
            }
            if guard.dirty
                && guard.canvas_x == snap.canvas_x
                && guard.canvas_y == snap.canvas_y
                && guard.canvas_w == snap.canvas_w
                && guard.canvas_h == snap.canvas_h
            {
                snap = guard.clone();
                guard.dirty = false;
                true
            } else {
                false
            }
        };

        let needs_draw = (desktop_updated
            || resized
            || tex_reset
            || canvas_changed
            || shell_changed
            || snap.dirty
            || became_dirty
            || !eng.has_rendered_frame)
            && eng.has_captured_frame;

        if needs_draw {
            match eng.render_and_present(&snap) {
                Ok(()) => {
                    device_backoff.reset();
                    eng.last_canvas_rect = Some(current_canvas);
                    eng.last_shell_rect = Some(current_shell);
                    eng.has_rendered_frame = true;
                }
                Err(EngineFault::DeviceLost(msg)) => {
                    let delay = device_backoff.next_delay("render_and_present", &msg);
                    shared.notify_device_lost("liquid-present-device-lost");
                    eng.teardown();
                    engine = None;
                    sleep_interruptible(&shared, delay);
                }
                Err(EngineFault::AdapterChanged) => {
                    eng.teardown();
                    engine = None;
                }
                Err(EngineFault::Transient(msg)) => {
                    let delay = device_backoff.next_delay("render_and_present", &msg);
                    sleep_interruptible(&shared, delay);
                }
            }
        }
    }

    if let Some(mut eng) = engine {
        eng.teardown();
    }
}

/// Dedicated Direct3D 11 + DXGI Desktop Duplication + DirectComposition Liquid Glass window
/// positioned directly behind the main VeilX Island Slint overlay HWND.
pub struct LiquidBackdropWindow {
    backdrop_hwnd: HWND,
    shared: Arc<SharedRenderSync>,
    render_thread: Option<JoinHandle<()>>,
    affinity_excluded: bool,
    last_slint_hwnd: AtomicIsize,
    last_synced_slint_hwnd: isize,
    last_synced_visible: bool,
    last_synced_canvas: Option<(i32, i32, i32, i32)>,
    last_synced_geom: Option<(i32, i32, i32, i32, f32, bool, f32)>,
    last_transparency_pct: u8,
}

impl LiquidBackdropWindow {
    /// Creates the hidden `WS_EX_NOREDIRECTIONBITMAP` backdrop HWND and spawns its zero-idle-spin
    /// GPU shader render thread (parked at 0% CPU/GPU until `sync(..., true, ...)` is called).
    pub fn new() -> Result<Self, String> {
        let backdrop_hwnd = create_backdrop_hwnd()?;
        let shared = Arc::new(SharedRenderSync::new());
        let thread_shared = Arc::clone(&shared);
        let hwnd_raw = backdrop_hwnd.0 as isize;

        let render_thread = thread::Builder::new()
            .name("veil-liquid-gpu".to_owned())
            .spawn(move || render_thread_main(hwnd_raw, thread_shared))
            .map_err(|e| {
                // SAFETY: Destroying `backdrop_hwnd` on thread spawn failure.
                let _ = unsafe { DestroyWindow(backdrop_hwnd) };
                format!("failed to spawn veil-liquid-gpu thread: {e}")
            })?;

        Ok(Self {
            backdrop_hwnd,
            shared,
            render_thread: Some(render_thread),
            affinity_excluded: false,
            last_slint_hwnd: AtomicIsize::new(0),
            last_synced_slint_hwnd: 0,
            last_synced_visible: false,
            last_synced_canvas: None,
            last_synced_geom: None,
            last_transparency_pct: DEFAULT_LIQUID_TRANSPARENCY,
        })
    }

    /// Registers an optional callback invoked immediately when `DXGI_ERROR_DEVICE_REMOVED` or
    /// `DXGI_ERROR_DEVICE_RESET` occurs on the Liquid Glass D3D11 device.
    pub fn set_device_lost_callback(&mut self, callback: Arc<dyn Fn(&'static str) + Send + Sync>) {
        self.shared.set_device_lost_callback(callback);
    }

    /// Updates live glass transparency (`0..=100`, where `100` is clearest and `0` is darkest)
    /// for the main Island Liquid Glass shader immediately. No-ops without waking the GPU thread
    /// when the transparency percentage is unchanged.
    pub fn set_transparency(&mut self, transparency_pct: u8) {
        let clamped_pct = transparency_pct.min(100);
        if clamped_pct == self.last_transparency_pct {
            return;
        }
        self.last_transparency_pct = clamped_pct;

        let clamped = f32::from(clamped_pct) / 100.0;
        let should_notify = {
            let mut guard = lock_unpoisoned(&self.shared.state);
            if (guard.transparency - clamped).abs() > 0.001 {
                guard.transparency = clamped;
                if guard.visible {
                    guard.dirty = true;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should_notify {
            self.shared.cv.notify_one();
        }
    }

    /// Synchronizes visibility, Z-order (immediately behind `slint_hwnd`), capture exclusion
    /// affinity, and exact `Ada`/`Çentik` physical geometry with the GPU Liquid Glass shader.
    ///
    /// Returns immediately without calling `SetWindowPos`, locking shared state, or waking the
    /// render thread when `(slint_hwnd, visible, geometry)` is identical to the last synced state.
    pub fn sync(
        &mut self,
        slint_hwnd: isize,
        visible: bool,
        geometry: Option<LiquidShellGeometry>,
    ) {
        if slint_hwnd != 0 {
            self.last_slint_hwnd.store(slint_hwnd, Ordering::Relaxed);
        }

        let Some(geom) =
            geometry.filter(|g| visible && g.width > 0 && g.height > 0 && slint_hwnd != 0)
        else {
            if !self.last_synced_visible && !self.affinity_excluded {
                return;
            }
            self.last_synced_visible = false;
            self.last_synced_canvas = None;
            self.last_synced_geom = None;

            {
                let mut guard = lock_unpoisoned(&self.shared.state);
                guard.visible = false;
                guard.dirty = false;
            }
            self.shared.cv.notify_one();

            // SAFETY: Hides our dedicated backdrop HWND when Liquid mode, GameStrip, or overlay is inactive.
            unsafe {
                let _ = ShowWindow(self.backdrop_hwnd, SW_HIDE);
            }
            self.set_capture_exclusion(slint_hwnd, false);
            return;
        };

        let ear_pad = if geom.is_notch {
            geom.ear_radius.ceil().max(0.0) as i32
        } else {
            0
        };
        let shell_x = geom.x.saturating_sub(ear_pad);
        let shell_y = geom.y;
        let shell_w = geom.width.saturating_add(ear_pad.saturating_mul(2)).max(1);
        let shell_h = geom.height.max(1);
        let canvas_x = geom.canvas_x.min(shell_x);
        let canvas_y = geom.canvas_y.min(shell_y);
        let canvas_right = geom
            .canvas_x
            .saturating_add(geom.canvas_w.max(1))
            .max(shell_x.saturating_add(shell_w));
        let canvas_bottom = geom
            .canvas_y
            .saturating_add(geom.canvas_h.max(1))
            .max(shell_y.saturating_add(shell_h));
        let canvas_w = canvas_right.saturating_sub(canvas_x).max(1);
        let canvas_h = canvas_bottom.saturating_sub(canvas_y).max(1);
        let norm_ear_radius = if geom.is_notch { geom.ear_radius } else { 0.0 };

        let canvas_tuple = (canvas_x, canvas_y, canvas_w, canvas_h);
        let canvas_unchanged = self.last_synced_visible
            && self.last_synced_slint_hwnd == slint_hwnd
            && self.last_synced_canvas == Some(canvas_tuple);
        let shell_unchanged = self.last_synced_geom.is_some_and(|prev| {
            prev.0 == shell_x
                && prev.1 == shell_y
                && prev.2 == shell_w
                && prev.3 == shell_h
                && (prev.4 - geom.corner_radius).abs() <= 0.25
                && prev.5 == geom.is_notch
                && (prev.6 - norm_ear_radius).abs() <= 0.25
        });
        if canvas_unchanged && shell_unchanged {
            return;
        }

        self.last_synced_slint_hwnd = slint_hwnd;
        self.last_synced_visible = true;
        self.last_synced_canvas = Some(canvas_tuple);
        self.last_synced_geom = Some((
            shell_x,
            shell_y,
            shell_w,
            shell_h,
            geom.corner_radius,
            geom.is_notch,
            norm_ear_radius,
        ));

        // Exclude both Slint overlay and backdrop from capture ONLY while Liquid is visible so
        // DXGI Desktop Duplication captures pure background pixels with zero feedback loop.
        self.set_capture_exclusion(slint_hwnd, true);

        // Position/size the fixed-canvas backdrop HWND ONLY on initial show, monitor/DPI change,
        // or HWND change — NEVER on hover expand/collapse so DXGI swapchain resize never stutters.
        if !canvas_unchanged {
            // SAFETY: Places `backdrop_hwnd` directly behind `slint_hwnd` in Z-order without stealing focus.
            let _ = unsafe {
                SetWindowPos(
                    self.backdrop_hwnd,
                    Some(HWND(slint_hwnd as *mut c_void)),
                    canvas_x,
                    canvas_y,
                    canvas_w,
                    canvas_h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
            };
        }

        {
            let mut guard = lock_unpoisoned(&self.shared.state);
            guard.visible = true;
            guard.canvas_x = canvas_x;
            guard.canvas_y = canvas_y;
            guard.canvas_w = canvas_w;
            guard.canvas_h = canvas_h;
            guard.shell_x = shell_x;
            guard.shell_y = shell_y;
            guard.shell_w = shell_w;
            guard.shell_h = shell_h;
            guard.corner_radius = geom.corner_radius;
            guard.is_notch = geom.is_notch;
            guard.ear_radius = norm_ear_radius;
            guard.dirty = true;
        }
        self.shared.cv.notify_one();
    }

    fn set_capture_exclusion(&mut self, slint_hwnd: isize, exclude: bool) {
        if self.affinity_excluded == exclude {
            return;
        }
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };

        let target_slint = if slint_hwnd != 0 {
            slint_hwnd
        } else {
            self.last_slint_hwnd.load(Ordering::Relaxed)
        };
        if target_slint != 0 {
            // SAFETY: `target_slint` is our live process-owned overlay HWND.
            let _ = unsafe {
                SetWindowDisplayAffinity(HWND(target_slint as *mut c_void), affinity)
            };
        }
        // SAFETY: `self.backdrop_hwnd` is our dedicated process-owned backdrop HWND.
        let _ = unsafe { SetWindowDisplayAffinity(self.backdrop_hwnd, affinity) };
        self.affinity_excluded = exclude;
    }
}

impl Drop for LiquidBackdropWindow {
    fn drop(&mut self) {
        {
            let mut guard = lock_unpoisoned(&self.shared.state);
            guard.visible = false;
            guard.shutdown = true;
        }
        self.shared.cv.notify_all();

        if let Some(handle) = self.render_thread.take() {
            let _ = handle.join();
        }

        let slint_hwnd = self.last_slint_hwnd.load(Ordering::Relaxed);
        self.set_capture_exclusion(slint_hwnd, false);

        // SAFETY: Render thread has joined and released DirectComposition/SwapChain references
        // before destroying `backdrop_hwnd`.
        unsafe {
            let _ = ShowWindow(self.backdrop_hwnd, SW_HIDE);
            let _ = DestroyWindow(self.backdrop_hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liquid_hlsl_vertex_and_pixel_shaders_compile() {
        assert_eq!(size_of::<LiquidConstants>() % 16, 0);
        let vs = compile_hlsl(LIQUID_SHADER_HLSL, s!("vs_main"), s!("vs_5_0"));
        assert!(vs.is_ok(), "vs_main HLSL compile failed: {:?}", vs.err());
        let ps_h = compile_hlsl(LIQUID_SHADER_HLSL, s!("ps_blur_h"), s!("ps_5_0"));
        assert!(
            ps_h.is_ok(),
            "ps_blur_h HLSL compile failed: {:?}",
            ps_h.err()
        );
        let ps_v = compile_hlsl(LIQUID_SHADER_HLSL, s!("ps_blur_v"), s!("ps_5_0"));
        assert!(
            ps_v.is_ok(),
            "ps_blur_v HLSL compile failed: {:?}",
            ps_v.err()
        );
        let ps_liq = compile_hlsl(LIQUID_SHADER_HLSL, s!("ps_liquid"), s!("ps_5_0"));
        assert!(
            ps_liq.is_ok(),
            "ps_liquid HLSL compile failed: {:?}",
            ps_liq.err()
        );
    }

    #[test]
    fn dirty_and_move_rect_intersection_handles_overlap_touch_outside_and_multimonitor() {
        let make_rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let make_move = |left, top, right, bottom| DXGI_OUTDUPL_MOVE_RECT {
            SourcePoint: windows::Win32::Foundation::POINT::default(),
            DestinationRect: make_rect(left, top, right, bottom),
        };

        // Primary monitor (0, 0): 126x32 island at (897, 0) with 24px pad -> [873, 1047) x [-24, 56).
        let primary_target = island_capture_rect_in_output(897, 0, 126, 32, 24, 0, 0);
        let primary_echo = island_capture_rect_in_output(897, 0, 126, 32, 2, 0, 0);
        assert_eq!(primary_target, make_rect(873, -24, 1047, 56));
        assert_eq!(primary_echo, make_rect(895, -2, 1025, 34));

        // 1a. Dirty rect strictly matching our own backdrop window -> SelfBoundsOnly (suppressible echo).
        assert_eq!(
            classify_metadata_intersection(
                primary_target,
                primary_echo,
                &[make_rect(897, 0, 1023, 32)],
                &[]
            ),
            MetadataHit::SelfBoundsOnly
        );

        // 1b. Overlapping external dirty rect extending past backdrop -> ExternalIntersection.
        assert_eq!(
            classify_metadata_intersection(
                primary_target,
                primary_echo,
                &[make_rect(900, 10, 960, 40)],
                &[]
            ),
            MetadataHit::ExternalIntersection
        );

        // 2. Overlapping move rect destination -> ExternalIntersection.
        assert_eq!(
            classify_metadata_intersection(
                primary_target,
                primary_echo,
                &[],
                &[make_move(1040, 20, 1100, 80)]
            ),
            MetadataHit::ExternalIntersection
        );

        // 3. Completely outside dirty & move rects (e.g. Task Manager / video lower on screen) -> skipped.
        assert_eq!(
            classify_metadata_intersection(
                primary_target,
                primary_echo,
                &[
                    make_rect(0, 600, 1920, 1080),
                    make_rect(0, 0, 500, 400),
                    make_rect(1200, 0, 1920, 300),
                ],
                &[make_move(100, 200, 800, 600)]
            ),
            MetadataHit::NoIntersection
        );

        // 4. Touching edges (half-open Win32 RECT semantics) -> does NOT intersect.
        assert_eq!(
            classify_metadata_intersection(
                primary_target,
                primary_echo,
                &[
                    make_rect(1047, 0, 1200, 56),  // touches right edge
                    make_rect(700, 0, 873, 56),    // touches left edge
                    make_rect(873, 56, 1047, 200), // touches bottom edge
                ],
                &[]
            ),
            MetadataHit::NoIntersection
        );

        // 5. Secondary monitor offset to the right (+1920, 0) and to the left (-1920, 100):
        // Island at desktop (2720, 0) on monitor origin (1920, 0) -> local [776, 950) x [-24, 56).
        let right_mon_target = island_capture_rect_in_output(2720, 0, 126, 32, 24, 1920, 0);
        let right_mon_echo = island_capture_rect_in_output(2720, 0, 126, 32, 2, 1920, 0);
        assert_eq!(right_mon_target, make_rect(776, -24, 950, 56));
        assert_eq!(
            classify_metadata_intersection(
                right_mon_target,
                right_mon_echo,
                &[make_rect(760, 0, 820, 40)],
                &[]
            ),
            MetadataHit::ExternalIntersection
        );
        assert_eq!(
            classify_metadata_intersection(
                right_mon_target,
                right_mon_echo,
                &[make_rect(2720, 0, 2846, 32)], // un-translated desktop coords do NOT match local
                &[]
            ),
            MetadataHit::NoIntersection
        );

        // Left secondary monitor origin (-1920, 100): island at desktop (-1020, 103), 126x32, pad 24
        // -> local [876, 1050) x [-21, 59).
        let left_mon_target = island_capture_rect_in_output(-1020, 103, 126, 32, 24, -1920, 100);
        let left_mon_echo = island_capture_rect_in_output(-1020, 103, 126, 32, 2, -1920, 100);
        assert_eq!(left_mon_target, make_rect(876, -21, 1050, 59));
        assert_eq!(
            classify_metadata_intersection(
                left_mon_target,
                left_mon_echo,
                &[make_rect(880, 0, 920, 45)],
                &[]
            ),
            MetadataHit::ExternalIntersection
        );
        assert_eq!(
            classify_metadata_intersection(
                left_mon_target,
                left_mon_echo,
                &[make_rect(0, 60, 1920, 1080)],
                &[]
            ),
            MetadataHit::NoIntersection
        );
    }

    #[test]
    fn liquid_backdrop_ex_style_enforces_cross_process_click_through_and_no_activate() {
        let bits = LIQUID_BACKDROP_EX_STYLE.0;
        assert_ne!(bits & WS_EX_NOREDIRECTIONBITMAP.0, 0);
        assert_ne!(bits & WS_EX_LAYERED.0, 0);
        assert_ne!(bits & WS_EX_TRANSPARENT.0, 0);
        assert_ne!(bits & WS_EX_NOACTIVATE.0, 0);
        assert_ne!(bits & WS_EX_TOOLWINDOW.0, 0);
        assert_ne!(bits & WS_EX_TOPMOST.0, 0);
    }
}
