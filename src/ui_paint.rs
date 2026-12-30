//! 主窗口自绘：布局计算、GDI 双缓冲绘制与命中测试。
use crate::controller::{Phase, Snapshot};
use crate::util::{format_clock, one_line, truncate_chars, APP_NAME};
use crate::win_ui::{main_hwnd, HitId, Runtime, Ui};
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const fn c(hex: u32) -> COLORREF {
    let r = (hex >> 16) & 0xFF;
    let g = (hex >> 8) & 0xFF;
    let b = hex & 0xFF;
    r | (g << 8) | (b << 16)
}

const BG: u32 = 0xF4F6FA;
const CARD: u32 = 0xFFFFFF;
const BORDER: u32 = 0xE3E8F0;
const TEXT: u32 = 0x0F172A;
const SUB: u32 = 0x64748B;
const MUTED: u32 = 0x94A3B8;
const ACCENT: u32 = 0x2563EB;
const ACCENT_D: u32 = 0x1D4ED8;
const ACCENT_L: u32 = 0xDBEAFE;
const SOFT: u32 = 0xEEF2F7;
const SOFT_HOVER: u32 = 0xE2E8F0;
const STAGE: u32 = 0x0B1220;
const STAGE_2: u32 = 0x0F1B2E;
const TRACK_LIGHT: u32 = 0xDDE4EE;
const TRACK_DARK: u32 = 0x334155;
const GREEN: u32 = 0x16A34A;
const GREEN_D: u32 = 0x15803D;
const AMBER: u32 = 0xD97706;
const RED: u32 = 0xDC2626;

#[derive(Clone, Copy)]
pub struct Layout {
    pub s: f32,
    pub cw: i32,
    pub ch: i32,
    pub fullscreen: bool,
    pub stage: RECT,
    pub video: RECT,
    pub bar: RECT,
    pub sidebar: Option<RECT>,
    pub title: RECT,
    pub source: RECT,
    pub progress_hit: RECT,
    pub progress_track: RECT,
    pub time_cur: RECT,
    pub time_tot: RECT,
    pub volume_hit: RECT,
    pub volume_track: RECT,
    pub btn_play: RECT,
    pub btn_stop: RECT,
    pub btn_mute: RECT,
    pub btn_full: RECT,
    pub btn_retry: RECT,
    /// 侧栏卡片「修改名称」按钮（无侧栏或全屏时为零矩形）。
    pub rename_btn: RECT,
}

fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

fn shift_rect(r: &mut RECT, dx: i32, dy: i32) {
    r.left += dx;
    r.right += dx;
    r.top += dy;
    r.bottom += dy;
}

impl Layout {
    /// 整体平移布局坐标（覆盖层窗口按局部坐标绘制时使用）。
    fn shifted(mut self, dx: i32, dy: i32) -> Layout {
        shift_rect(&mut self.stage, dx, dy);
        shift_rect(&mut self.video, dx, dy);
        shift_rect(&mut self.bar, dx, dy);
        shift_rect(&mut self.title, dx, dy);
        shift_rect(&mut self.source, dx, dy);
        shift_rect(&mut self.progress_hit, dx, dy);
        shift_rect(&mut self.progress_track, dx, dy);
        shift_rect(&mut self.time_cur, dx, dy);
        shift_rect(&mut self.time_tot, dx, dy);
        shift_rect(&mut self.volume_hit, dx, dy);
        shift_rect(&mut self.volume_track, dx, dy);
        shift_rect(&mut self.btn_play, dx, dy);
        shift_rect(&mut self.btn_stop, dx, dy);
        shift_rect(&mut self.btn_mute, dx, dy);
        shift_rect(&mut self.btn_full, dx, dy);
        shift_rect(&mut self.btn_retry, dx, dy);
        shift_rect(&mut self.rename_btn, dx, dy);
        if let Some(s) = &mut self.sidebar {
            shift_rect(s, dx, dy);
        }
        self
    }
}

#[inline]
fn px(v: f32, s: f32) -> i32 {
    (v * s).round() as i32
}

#[inline]
fn fs(v: f32, s: f32) -> i32 {
    (v * s).round().max(8.0) as i32
}

pub fn compute_layout(cw: i32, ch: i32, snap: &Snapshot, fullscreen: bool, base: f32) -> Layout {
    let cw = cw.max(320);
    let ch = ch.max(240);
    let base = base.max(0.75);
    // 重试按钮在舞台中心偏下。
    if fullscreen {
        let s = base
            .max(1.0)
            .min((cw as f32 / 1040.0).max(0.80))
            .min((ch as f32 / 600.0).max(0.80));
        let pad = px(24.0, s);
        let bar_h = px(94.0, s);
        let top = ch - bar_h;
        // 真全屏：视频画面占满整个屏幕，控制栏只作为底部覆盖层，不占画面空间。
        let stage = rc(0, 0, cw, ch);
        let bar = rc(0, top, cw, ch);
        let title = rc(pad, top + px(6.0, s), cw - pad, top + px(28.0, s));
        let row_y = top + px(30.0, s);
        let prog_h = px(20.0, s);
        let tw = px(46.0, s);
        let tr_h = px(6.0, s);
        let mid = row_y + prog_h / 2;
        let progress_track = rc(pad + tw + px(4.0, s), mid - tr_h / 2, cw - pad - tw - px(4.0, s), mid + tr_h / 2);
        let btn_y = top + px(54.0, s);
        let btn_h = px(32.0, s);
        let btn_play = rc(pad, btn_y, pad + px(96.0, s), btn_y + btn_h);
        let btn_stop = rc(btn_play.right + px(8.0, s), btn_y, btn_play.right + px(8.0, s) + px(80.0, s), btn_y + btn_h);
        let mute_w = px(32.0, s);
        let btn_mute = rc(btn_stop.right + px(10.0, s), btn_y, btn_stop.right + px(10.0, s) + mute_w, btn_y + btn_h);
        let vt_h = px(6.0, s);
        let vmid = btn_y + btn_h / 2;
        let volume_track = rc(btn_mute.right + px(6.0, s), vmid - vt_h / 2, btn_mute.right + px(6.0, s) + px(76.0, s), vmid + vt_h / 2);
        let btn_full = rc(cw - pad - px(108.0, s), btn_y, cw - pad, btn_y + btn_h);
        let cx = cw / 2;
        let cy = top / 2;
        let btn_retry = rc(cx - px(56.0, s), cy + px(70.0, s), cx + px(56.0, s), cy + px(108.0, s));
        return Layout {
            s,
            cw,
            ch,
            fullscreen: true,
            stage,
            video: stage,
            bar,
            sidebar: None,
            title,
            source: rc(0, 0, 0, 0),
            progress_hit: rc(progress_track.left, row_y, progress_track.right, row_y + prog_h),
            progress_track,
            time_cur: rc(pad, row_y, pad + tw, row_y + prog_h),
            time_tot: rc(cw - pad - tw, row_y, cw - pad, row_y + prog_h),
            volume_hit: rc(volume_track.left, btn_y, volume_track.right, btn_y + btn_h),
            volume_track,
            btn_play,
            btn_stop,
            btn_mute,
            btn_full,
            btn_retry,
            rename_btn: rc(0, 0, 0, 0),
        };
    }

    let s = base
        .min((cw as f32 / 1040.0).max(0.72))
        .min((ch as f32 / 560.0).max(0.72))
        .max(0.72);
    let m = px(20.0, s);
    let header_h = px(60.0, s);
    let controls_h = px(104.0, s);
    let content_top = header_h + px(8.0, s);
    let sidebar_w = px(282.0, s);
    let gap = px(14.0, s);
    let show_sidebar = (cw as f32) >= 930.0 * base.min(1.15);
    let stage_w = cw - 2 * m - if show_sidebar { sidebar_w + gap } else { 0 };
    let stage_x = m;
    let stage_y = content_top;
    let stage_h = (ch - px(8.0, s) - controls_h - stage_y).max(px(170.0, s));
    let stage = rc(stage_x, stage_y, stage_x + stage_w, stage_y + stage_h);

    let row_top = stage.bottom + px(9.0, s);
    let title_h = px(24.0, s);
    let src_w = (stage_w * 44 / 100).max(px(120.0, s));
    let title = rc(m, row_top, stage.right - src_w - px(8.0, s), row_top + title_h);
    let source = rc(stage.right - src_w, row_top, stage.right, row_top + title_h);

    let row_y = row_top + title_h + px(2.0, s);
    let prog_h = px(24.0, s);
    let tw = px(48.0, s);
    let tr_h = px(6.0, s);
    let mid = row_y + prog_h / 2;
    let progress_track = rc(m + tw + px(4.0, s), mid - tr_h / 2, stage.right - tw - px(4.0, s), mid + tr_h / 2);
    let time_cur = rc(m, row_y, m + tw, row_y + prog_h);
    let time_tot = rc(stage.right - tw, row_y, stage.right, row_y + prog_h);

    let btn_y = row_y + prog_h + px(8.0, s);
    let btn_h = px(38.0, s);
    let btn_play = rc(m, btn_y, m + px(112.0, s), btn_y + btn_h);
    let btn_stop = rc(btn_play.right + px(10.0, s), btn_y, btn_play.right + px(10.0, s) + px(88.0, s), btn_y + btn_h);
    let mute_w = px(36.0, s);
    let btn_mute = rc(btn_stop.right + px(14.0, s), btn_y, btn_stop.right + px(14.0, s) + mute_w, btn_y + btn_h);
    let vt_h = px(6.0, s);
    let vmid = btn_y + btn_h / 2;
    let volume_track = rc(btn_mute.right + px(8.0, s), vmid - vt_h / 2, btn_mute.right + px(8.0, s) + px(86.0, s), vmid + vt_h / 2);
    let btn_full = rc(stage.right - px(94.0, s), btn_y, stage.right, btn_y + btn_h);

    let sidebar = if show_sidebar {
        Some(rc(cw - m - sidebar_w, content_top, cw - m, ch - px(8.0, s)))
    } else {
        None
    };

    let cx = (stage.left + stage.right) / 2;
    let cy = (stage.top + stage.bottom) / 2;
    let btn_retry = rc(cx - px(56.0, s), cy + px(72.0, s), cx + px(56.0, s), cy + px(110.0, s));
    let rename_btn = match sidebar {
        Some(side) => rename_btn_rect(side, s),
        None => rc(0, 0, 0, 0),
    };
    let _ = snap;
    Layout {
        s,
        cw,
        ch,
        fullscreen: false,
        stage,
        video: stage,
        bar: rc(0, 0, 0, 0),
        sidebar,
        title,
        source,
        progress_hit: rc(progress_track.left, row_y, progress_track.right, row_y + prog_h),
        progress_track,
        time_cur,
        time_tot,
        volume_hit: rc(volume_track.left, btn_y, volume_track.right, btn_y + btn_h),
        volume_track,
        btn_play,
        btn_stop,
        btn_mute,
        btn_full,
        btn_retry,
        rename_btn,
    }
}

/// 侧栏「设备信息」卡片里「修改名称」按钮的位置（与 paint_sidebar 共用）。
fn rename_btn_rect(side: RECT, s: f32) -> RECT {
    let card1 = rc(side.left, side.top, side.right, side.top + px(186.0, s));
    let bw = px(76.0, s);
    let bh = px(26.0, s);
    rc(card1.right - px(14.0, s) - bw, card1.top + px(20.0, s), card1.right - px(14.0, s), card1.top + px(20.0, s) + bh)
}

pub fn seekable(snap: &Snapshot) -> bool {
    snap.duration_ms > 0 && matches!(snap.phase, Phase::Playing | Phase::Paused | Phase::Buffering)
}

fn play_clickable(snap: &Snapshot) -> bool {
    !snap.uri.is_empty() && !matches!(snap.phase, Phase::Connecting | Phase::Reconnecting)
}

fn stop_clickable(snap: &Snapshot) -> bool {
    !snap.uri.is_empty()
        && matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Playing | Phase::Buffering | Phase::Paused)
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub fn hit_test(l: &Layout, snap: &Snapshot, x: i32, y: i32) -> HitId {
    if inside(&l.rename_btn, x, y) {
        return HitId::Rename;
    }
    if inside(&l.btn_play, x, y) && play_clickable(snap) {
        return HitId::Play;
    }
    if inside(&l.btn_stop, x, y) && stop_clickable(snap) {
        return HitId::Stop;
    }
    if inside(&l.btn_full, x, y) {
        return HitId::Full;
    }
    if inside(&l.btn_mute, x, y) {
        return HitId::Mute;
    }
    if snap.phase == Phase::Error && inside(&l.btn_retry, x, y) {
        return HitId::Retry;
    }
    if seekable(snap) && inside(&l.progress_hit, x, y) {
        return HitId::Progress;
    }
    if inside(&l.volume_hit, x, y) {
        return HitId::Volume;
    }
    HitId::None
}

// ---------------- 字体与基础 GDI 封装 ----------------

unsafe fn get_font(ui: &mut Ui, px_size: i32, weight: i32) -> HFONT {
    let key = (px_size.max(8), weight);
    if let Some(h) = ui.fonts.get(&key) {
        return *h as HFONT;
    }
    let face = crate::win_ui::wide("Microsoft YaHei UI");
    let h = CreateFontW(
        -key.0,
        0,
        0,
        0,
        key.1,
        0,
        0,
        0,
        1, // DEFAULT_CHARSET
        0,
        0,
        5, // CLEARTYPE_QUALITY
        0,
        face.as_ptr(),
    );
    ui.fonts.insert(key, h as usize);
    h
}

unsafe fn draw_text_aligned(ui: &mut Ui, hdc: HDC, text: &str, r: RECT, px_size: i32, weight: i32, color: u32, align: u32) {
    let font = get_font(ui, px_size, weight);
    let old = SelectObject(hdc, font as HGDIOBJ);
    SetTextColor(hdc, c(color));
    SetBkMode(hdc, 1); // TRANSPARENT
    let mut rr = r;
    let mut fmt = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
    if align == 1 {
        fmt |= DT_CENTER;
    } else if align == 2 {
        fmt |= DT_RIGHT;
    }
    let w = crate::win_ui::wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, &mut rr, fmt);
    SelectObject(hdc, old);
}

unsafe fn draw_text_wrap(ui: &mut Ui, hdc: HDC, text: &str, r: RECT, px_size: i32, weight: i32, color: u32, center: bool) {
    let font = get_font(ui, px_size, weight);
    let old = SelectObject(hdc, font as HGDIOBJ);
    SetTextColor(hdc, c(color));
    SetBkMode(hdc, 1);
    let mut rr = r;
    let fmt = DT_WORDBREAK | DT_NOPREFIX | if center { DT_CENTER } else { DT_LEFT };
    let w = crate::win_ui::wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, &mut rr, fmt);
    SelectObject(hdc, old);
}

unsafe fn measure_text(ui: &mut Ui, hdc: HDC, text: &str, px_size: i32, weight: i32) -> i32 {
    let font = get_font(ui, px_size, weight);
    let old = SelectObject(hdc, font as HGDIOBJ);
    let mut rr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let w = crate::win_ui::wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, &mut rr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old);
    rr.right - rr.left
}

unsafe fn fill_rect(hdc: HDC, r: RECT, color: u32) {
    let b = CreateSolidBrush(c(color));
    FillRect(hdc, &r, b);
    DeleteObject(b as HGDIOBJ);
}

unsafe fn fill_round(hdc: HDC, r: RECT, radius: i32, color: u32) {
    let b = CreateSolidBrush(c(color));
    let old_b = SelectObject(hdc, b as HGDIOBJ);
    let pen = CreatePen(PS_NULL, 1, 0);
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    let d = (radius * 2).max(2);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, d, d);
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(b as HGDIOBJ);
}

unsafe fn stroke_round(hdc: HDC, r: RECT, radius: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), c(color));
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    let hollow = GetStockObject(5); // NULL_BRUSH / HOLLOW_BRUSH
    let old_b = SelectObject(hdc, hollow);
    let d = (radius * 2).max(2);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, d, d);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn fill_ellipse(hdc: HDC, cx: i32, cy: i32, rx: i32, ry: i32, color: u32) {
    let b = CreateSolidBrush(c(color));
    let old_b = SelectObject(hdc, b as HGDIOBJ);
    let pen = CreatePen(PS_NULL, 1, 0);
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    Ellipse(hdc, cx - rx, cy - ry, cx + rx, cy + ry);
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(b as HGDIOBJ);
}

unsafe fn stroke_ellipse(hdc: HDC, cx: i32, cy: i32, rx: i32, ry: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), c(color));
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(5));
    Ellipse(hdc, cx - rx, cy - ry, cx + rx, cy + ry);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn draw_line(hdc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), c(color));
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    MoveToEx(hdc, x1, y1, std::ptr::null_mut());
    LineTo(hdc, x2, y2);
    SelectObject(hdc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn draw_arc_quad(hdc: HDC, cx: i32, cy: i32, r: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), c(color));
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(5));
    Arc(hdc, cx - r, cy - r, cx + r, cy + r, cx, cy - r, cx + r, cy);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn draw_polygon_fill(hdc: HDC, pts: &[POINT], color: u32) {
    let b = CreateSolidBrush(c(color));
    let old_b = SelectObject(hdc, b as HGDIOBJ);
    let pen = CreatePen(PS_NULL, 1, 0);
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(b as HGDIOBJ);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnIcon {
    None,
    Play,
    Pause,
    Stop,
}

unsafe fn draw_button(
    hdc: HDC,
    ui: &mut Ui,
    r: RECT,
    label: &str,
    icon: BtnIcon,
    primary: bool,
    hovered: bool,
    enabled: bool,
    dark: bool,
    s: f32,
) {
    let radius = ((r.bottom - r.top) / 2).max(4);
    let (bg, fg) = if !enabled {
        if dark {
            (0x1E293B, 0x64748B)
        } else if primary {
            (0xE2E8F0, 0x94A3B8)
        } else {
            (SOFT, 0xA8B4C4)
        }
    } else if primary {
        (if hovered { ACCENT_D } else { ACCENT }, 0xFFFFFF)
    } else if dark {
        (if hovered { 0x334155 } else { 0x1E293B }, 0xE2E8F0)
    } else {
        (if hovered { SOFT_HOVER } else { SOFT }, 0x334155)
    };
    fill_round(hdc, r, radius, bg);
    if !primary && enabled && !dark {
        stroke_round(hdc, r, radius, BORDER, 1);
    }
    let text_px = fs(13.0, s);
    let weight = 700;
    let tw = measure_text(ui, hdc, label, text_px, weight);
    let icon_sz = fs(11.0, s);
    let gap = if icon == BtnIcon::None { 0 } else { px(7.0, s) };
    let total = if icon == BtnIcon::None { tw } else { icon_sz + gap + tw };
    let start_x = (r.left + r.right) / 2 - total / 2;
    let cy = (r.top + r.bottom) / 2;
    if icon != BtnIcon::None {
        let ix = start_x;
        let iy = cy - icon_sz / 2;
        match icon {
            BtnIcon::Play => {
                let pts = [
                    POINT { x: ix + icon_sz / 6, y: iy },
                    POINT { x: ix + icon_sz / 6, y: iy + icon_sz },
                    POINT { x: ix + icon_sz, y: iy + icon_sz / 2 },
                ];
                draw_polygon_fill(hdc, &pts, fg);
            }
            BtnIcon::Pause => {
                let bw = (icon_sz / 4).max(2);
                fill_round(hdc, rc(ix + icon_sz / 8, iy, ix + icon_sz / 8 + bw, iy + icon_sz), 1, fg);
                fill_round(hdc, rc(ix + icon_sz - icon_sz / 8 - bw, iy, ix + icon_sz - icon_sz / 8, iy + icon_sz), 1, fg);
            }
            BtnIcon::Stop => {
                let pad = icon_sz / 6;
                fill_round(hdc, rc(ix + pad, iy + pad, ix + icon_sz - pad, iy + icon_sz - pad), 2, fg);
            }
            BtnIcon::None => {}
        }
    }
    let tr = rc(start_x + if icon == BtnIcon::None { 0 } else { icon_sz + gap }, r.top, r.right, r.bottom + 1);
    draw_text_aligned(ui, hdc, label, tr, text_px, weight, fg, 0);
}

unsafe fn draw_speaker_icon(hdc: HDC, r: RECT, color: u32, muted: bool) {
    let s = (r.bottom - r.top) as f32;
    let cx = (r.left + r.right) / 2;
    let cy = (r.top + r.bottom) / 2;
    let u = (s / 20.0).max(1.0);
    let bx = (cx as f32 - 8.0 * u) as i32;
    let by = (cy as f32 - 3.0 * u) as i32;
    fill_round(hdc, rc(bx, by, (bx as f32 + 5.0 * u) as i32, (by as f32 + 6.0 * u) as i32), (u) as i32, color);
    let pts = [
        POINT { x: (bx as f32 + 4.0 * u) as i32, y: by },
        POINT { x: (bx as f32 + 9.0 * u) as i32, y: (by as f32 - 4.0 * u) as i32 },
        POINT { x: (bx as f32 + 9.0 * u) as i32, y: (by as f32 + 10.0 * u) as i32 },
        POINT { x: (bx as f32 + 4.0 * u) as i32, y: (by as f32 + 6.0 * u) as i32 },
    ];
    draw_polygon_fill(hdc, &pts, color);
    if muted {
        draw_line(hdc, (cx as f32 - 2.0 * u) as i32, (cy as f32 - 4.0 * u) as i32, (cx as f32 + 8.0 * u) as i32, (cy as f32 + 5.0 * u) as i32, RED, (1.8 * u) as i32);
    } else {
        draw_arc_quad(hdc, (bx as f32 + 7.0 * u) as i32, cy, (5.0 * u) as i32, color, (1.5 * u).max(1.0) as i32);
    }
}

unsafe fn draw_cast_icon(hdc: HDC, ui: &mut Ui, cx: i32, cy: i32, size: i32, color: u32, accent: u32) {
    let w = (size as f32 * 1.26) as i32;
    let h = (size as f32 * 0.84) as i32;
    let left = cx - w / 2;
    let top = cy - (size as f32 * 0.44) as i32;
    let screen = rc(left, top, left + w, top + h);
    let rad = ((size as f32) * 0.12) as i32;
    fill_round(hdc, screen, rad, STAGE_2);
    let pen_w = ((size as f32) * 0.06).round().max(2.0) as i32;
    stroke_round(hdc, screen, rad, color, pen_w);
    // 底座
    let base_y = screen.bottom + ((size as f32) * 0.12) as i32;
    draw_line(hdc, cx, screen.bottom, cx, base_y, color, pen_w);
    let half = ((size as f32) * 0.26) as i32;
    draw_line(hdc, cx - half, base_y + pen_w / 2, cx + half, base_y + pen_w / 2, color, pen_w + 1);
    // 屏幕内播放三角
    let tri = ((size as f32) * 0.34) as i32;
    let tx = cx - tri / 3;
    let ty = top + h / 2 - tri / 2;
    let pts = [
        POINT { x: tx, y: ty },
        POINT { x: tx, y: ty + tri },
        POINT { x: tx + tri * 9 / 10, y: ty + tri / 2 },
    ];
    draw_polygon_fill(hdc, &pts, accent);
    // 左下角投屏弧线
    let ox = left + ((size as f32) * 0.13) as i32;
    let oy = screen.bottom - ((size as f32) * 0.12) as i32;
    let arc_w = ((size as f32) * 0.07).round().max(2.0) as i32;
    for (k, rr) in [0.20f32, 0.38, 0.56].iter().enumerate() {
        let r = ((size as f32) * rr) as i32;
        let col = [0x60A5FAu32, 0x93C5FD, 0xBFDBFE][k];
        draw_arc_quad(hdc, ox, oy, r, col, arc_w);
    }
    fill_ellipse(hdc, ox, oy, ((size as f32) * 0.07) as i32, ((size as f32) * 0.07) as i32, 0x60A5FA);
    let _ = ui;
}

unsafe fn draw_warning_icon(hdc: HDC, ui: &mut Ui, cx: i32, cy: i32, size: i32) {
    let half = size / 2;
    let pts = [
        POINT { x: cx, y: cy - half },
        POINT { x: cx - half, y: cy + half * 8 / 10 },
        POINT { x: cx + half, y: cy + half * 8 / 10 },
    ];
    draw_polygon_fill(hdc, &pts, 0xF59E0B);
    let fs_px = ((size as f32) * 0.58) as i32;
    draw_text_aligned(
        ui,
        hdc,
        "!",
        rc(cx - half, cy - fs_px * 6 / 10, cx + half, cy + half * 8 / 10),
        fs_px,
        800,
        STAGE,
        1,
    );
}

unsafe fn draw_check_icon(hdc: HDC, cx: i32, cy: i32, r: i32) {
    fill_ellipse(hdc, cx, cy, r, r, 0x16A34A);
    let pts = [
        POINT { x: cx - r * 42 / 100, y: cy + r * 2 / 100 },
        POINT { x: cx - r * 10 / 100, y: cy + r * 34 / 100 },
        POINT { x: cx + r * 46 / 100, y: cy - r * 30 / 100 },
    ];
    let pen = CreatePen(PS_SOLID, ((r as f32) * 0.16).max(2.0) as i32, c(0xFFFFFF));
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    MoveToEx(hdc, pts[0].x, pts[0].y, std::ptr::null_mut());
    LineTo(hdc, pts[1].x, pts[1].y);
    LineTo(hdc, pts[2].x, pts[2].y);
    SelectObject(hdc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

// ---------------- 主绘制 ----------------

pub unsafe fn paint_main(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc_client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc_client);
    let cw = rc_client.right - rc_client.left;
    let ch = rc_client.bottom - rc_client.top;
    let Some(rt) = crate::win_ui::global_runtime() else {
        EndPaint(hwnd, &ps);
        return;
    };
    if cw <= 0 || ch <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);
    let snap = rt.ctrl.snapshot();
    let mut ui = rt.ui.lock().unwrap();
    let l = compute_layout(cw, ch, &snap, ui.fullscreen, ui.dpi_scale);
    paint_scene(mem, &rt, &mut ui, &snap, &l);
    let _ = BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn paint_scene(hdc: HDC, rt: &Arc<Runtime>, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let full = l.fullscreen;
    fill_rect(hdc, rc(0, 0, l.cw, l.ch), if full { STAGE } else { BG });
    if full {
        paint_fullscreen_chrome(hdc, rt, ui, snap, l);
    } else {
        paint_header(hdc, rt, ui, snap, l);
        if let Some(side) = l.sidebar {
            paint_sidebar(hdc, rt, ui, snap, side, s);
        }
    }
    paint_stage(hdc, ui, snap, l);
    // 全屏时控制栏由独立覆盖层窗口（paint_overlay）绘制在视频画面之上，主窗口只画画面底层。
    if !full {
        paint_controls(hdc, ui, snap, l);
    }
}

/// 全屏底部控制栏（覆盖层窗口）绘制：视频保持铺满全屏，控制栏叠在其上。
pub unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let Some(rt) = crate::win_ui::global_runtime() else {
        EndPaint(hwnd, &ps);
        return;
    };
    let main = main_hwnd();
    if main.is_null() {
        EndPaint(hwnd, &ps);
        return;
    }
    let mut rc_main: RECT = std::mem::zeroed();
    GetClientRect(main, &mut rc_main);
    let cw = rc_main.right - rc_main.left;
    let ch = rc_main.bottom - rc_main.top;
    let mut rc_ov: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc_ov);
    let ow = (rc_ov.right - rc_ov.left).max(1);
    let oh = (rc_ov.bottom - rc_ov.top).max(1);
    if cw <= 0 || ch <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let snap = rt.ctrl.snapshot();
    let mut ui = rt.ui.lock().unwrap();
    let abs = compute_layout(cw, ch, &snap, true, ui.dpi_scale);
    if abs.bar.bottom - abs.bar.top <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    // 覆盖层窗口仅覆盖底部控制栏区域：把布局坐标平移到覆盖层局部坐标后绘制。
    let l = abs.shifted(-abs.bar.left, -abs.bar.top);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, ow, oh);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);
    fill_rect(mem, l.bar, STAGE);
    fill_rect(mem, rc(l.bar.left, l.bar.top, l.bar.right, l.bar.top + 1), 0x1E293B);
    paint_controls(mem, &mut ui, &snap, &l);
    let _ = BitBlt(hdc, 0, 0, ow, oh, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn status_style(snap: &Snapshot) -> (&'static str, u32, u32, u32) {
    match snap.phase {
        Phase::Idle => {
            if snap.uri.is_empty() {
                ("等待连接", 0xECFDF5, 0x047857, 0x10B981)
            } else {
                ("已停止", 0xF1F5F9, 0x475569, 0x94A3B8)
            }
        }
        Phase::Connecting => ("正在连接", 0xFFF7ED, 0xB45309, 0xF59E0B),
        Phase::Playing => ("正在投屏", 0xECFDF5, 0x047857, 0x10B981),
        Phase::Buffering => ("缓冲中", 0xFFF7ED, 0xB45309, 0xF59E0B),
        Phase::Paused => ("已暂停", 0xEFF6FF, 0x1D4ED8, 0x3B82F6),
        Phase::Reconnecting => ("重连中", 0xFFF7ED, 0xB45309, 0xF59E0B),
        Phase::Error => ("播放失败", 0xFEF2F2, 0xB91C1C, 0xEF4444),
        Phase::Ended => ("播放结束", 0xF1F5F9, 0x475569, 0x94A3B8),
    }
}

unsafe fn paint_header(hdc: HDC, _rt: &Arc<Runtime>, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let hh = px(60.0, s);
    fill_rect(hdc, rc(0, 0, l.cw, hh), CARD);
    fill_rect(hdc, rc(0, hh - 1, l.cw, hh), BORDER);
    let m = px(20.0, s);
    let icon_sz = px(32.0, s);
    if ui.app_icon != 0 {
        let _ = DrawIconEx(hdc, m, (hh - icon_sz) / 2, ui.app_icon as HICON, icon_sz, icon_sz, 0, std::ptr::null_mut(), DI_NORMAL);
    }
    let bx = m + px(42.0, s);
    let brand = APP_NAME;
    let brand_px = fs(16.5, s);
    let bw = measure_text(ui, hdc, brand, brand_px, 800);
    let status_area = px(150.0, s);
    let brand_right = (bx + bw).min(l.cw - m - status_area);
    draw_text_aligned(ui, hdc, brand, rc(bx, 0, brand_right, hh), brand_px, 800, TEXT, 0);
    if brand_right >= bx + bw {
        let sx = bx + bw + px(12.0, s);
        let sub_right = l.cw - m - status_area;
        if sub_right - sx > px(60.0, s) {
            draw_text_aligned(ui, hdc, "DLNA 投屏接收端", rc(sx, 0, sub_right, hh), fs(11.5, s), 500, SUB, 0);
        }
    }

    let (label, bg, fg, dot) = status_style(snap);
    let tp = fs(12.5, s);
    let tw = measure_text(ui, hdc, label, tp, 700);
    let pill_w = tw + px(38.0, s);
    let pill_h = px(30.0, s);
    let pill = rc(l.cw - m - pill_w, (hh - pill_h) / 2, l.cw - m, (hh - pill_h) / 2 + pill_h);
    fill_round(hdc, pill, pill_h / 2, bg);
    fill_ellipse(hdc, pill.left + px(15.0, s), pill.top + pill_h / 2, px(4.0, s).max(3), px(4.0, s).max(3), dot);
    draw_text_aligned(ui, hdc, label, rc(pill.left + px(24.0, s), pill.top, pill.right - px(10.0, s), pill.bottom), tp, 700, fg, 0);
}

unsafe fn paint_sidebar(hdc: HDC, rt: &Arc<Runtime>, ui: &mut Ui, snap: &Snapshot, side: RECT, s: f32) {
    let pad = px(16.0, s);
    let card_r = px(12.0, s);
    let x = side.left + pad;
    let w = side.right - side.left - 2 * pad;

    // 卡片 1：设备信息
    let card1_h = px(186.0, s);
    let card1 = rc(side.left, side.top, side.right, side.top + card1_h);
    fill_round(hdc, card1, card_r, CARD);
    stroke_round(hdc, card1, card_r, BORDER, 1);
    draw_text_aligned(ui, hdc, "本机设备名称", rc(x, card1.top + px(13.0, s), x + w, card1.top + px(32.0, s)), fs(12.0, s), 500, SUB, 0);
    let rename_btn = rename_btn_rect(side, s);
    let name_right = rename_btn.left - px(8.0, s);
    draw_text_aligned(ui, hdc, &snap.config.device_name, rc(x, card1.top + px(33.0, s), name_right, card1.top + px(64.0, s)), fs(22.0, s), 800, TEXT, 0);
    let rename_hover = ui.hover == HitId::Rename;
    let rr = (rename_btn.bottom - rename_btn.top) / 2;
    fill_round(hdc, rename_btn, rr, if rename_hover { ACCENT_L } else { SOFT });
    stroke_round(hdc, rename_btn, rr, if rename_hover { ACCENT } else { BORDER }, 1);
    draw_text_aligned(
        ui,
        hdc,
        "修改名称",
        rename_btn,
        fs(11.5, s),
        700,
        if rename_hover { ACCENT_D } else { ACCENT },
        1,
    );
    draw_text_aligned(ui, hdc, "手机投屏列表中显示这个名字，可随时修改", rc(x, card1.top + px(68.0, s), x + w, card1.top + px(88.0, s)), fs(11.5, s), 500, SUB, 0);
    fill_rect(hdc, rc(x, card1.top + px(94.0, s), x + w, card1.top + px(95.0, s)), BORDER);
    let row_px = fs(12.5, s);
    let row_h = px(23.0, s);
    let mut ry = card1.top + px(101.0, s);
    let ip = if rt.local_ip.is_empty() {
        format!("未检测到局域网 · 端口 {}", snap.http_port)
    } else {
        format!("{}:{}", rt.local_ip, snap.http_port)
    };
    draw_text_aligned(ui, hdc, "局域网地址", rc(x, ry, x + w, ry + row_h), row_px, 500, SUB, 0);
    draw_text_aligned(ui, hdc, &ip, rc(x + w * 35 / 100, ry, x + w, ry + row_h), row_px, 600, TEXT, 2);
    ry += row_h;
    draw_text_aligned(ui, hdc, "投屏服务", rc(x, ry, x + w, ry + row_h), row_px, 500, SUB, 0);
    draw_text_aligned(ui, hdc, "运行中 · DLNA / UPnP", rc(x + w * 35 / 100, ry, x + w, ry + row_h), row_px, 600, GREEN_D, 2);
    ry += row_h;
    let cc = if snap.config.reconnect_enabled { "已开启" } else { "已关闭" };
    draw_text_aligned(ui, hdc, "断线自动重连", rc(x, ry, x + w, ry + row_h), row_px, 500, SUB, 0);
    draw_text_aligned(ui, hdc, cc, rc(x + w * 35 / 100, ry, x + w, ry + row_h), row_px, 600, if snap.config.reconnect_enabled { ACCENT } else { MUTED }, 2);

    // 卡片 2：投屏步骤
    let card2 = rc(side.left, card1.bottom + px(12.0, s), side.right, side.bottom);
    if card2.bottom - card2.top < px(120.0, s) {
        return;
    }
    fill_round(hdc, card2, card_r, CARD);
    stroke_round(hdc, card2, card_r, BORDER, 1);
    draw_text_aligned(ui, hdc, "如何投屏", rc(x, card2.top + px(13.0, s), x + w, card2.top + px(36.0, s)), fs(14.5, s), 700, TEXT, 0);
    let step3 = format!("在列表中选择「{}」", snap.config.device_name);
    let steps = [
        ("1", "手机与电脑连接同一个 Wi‑Fi".to_string(), false),
        ("2", "打开视频 App，点「TV / 投屏」".to_string(), false),
        ("3", step3, true),
    ];
    let mut sy = card2.top + px(44.0, s);
    let step_h = px(27.0, s);
    for (num, text, hot) in &steps {
        let hot = *hot;
        let cr = px(9.0, s).max(7);
        let ccy = sy + step_h / 2;
        fill_ellipse(hdc, x + cr, ccy, cr, cr, if hot { ACCENT } else { ACCENT_L });
        draw_text_aligned(
            ui,
            hdc,
            num,
            rc(x, ccy - cr, x + 2 * cr, ccy + cr + 1),
            fs(11.0, s),
            700,
            if hot { 0xFFFFFF } else { ACCENT_D },
            1,
        );
        draw_text_aligned(
            ui,
            hdc,
            text,
            rc(x + px(26.0, s), sy, x + w, sy + step_h),
            fs(12.5, s),
            if hot { 700 } else { 500 },
            if hot { ACCENT_D } else { TEXT },
            0,
        );
        sy += step_h;
    }
    // 说明/排障提示：空间足够时绘制。
    let note_top = sy + px(6.0, s);
    if card2.bottom - note_top >= px(76.0, s) {
        fill_rect(hdc, rc(x, note_top, x + w, note_top + 1), BORDER);
        draw_text_aligned(ui, hdc, "找不到设备？", rc(x, note_top + px(8.0, s), x + w, note_top + px(28.0, s)), fs(12.0, s), 700, TEXT, 0);
        let note = "确认 Windows 防火墙已允许本程序，并关闭手机代理/VPN 后重试。iPhone 控制中心的「屏幕镜像」使用 AirPlay，本软件不支持。";
        draw_text_wrap(ui, hdc, note, rc(x, note_top + px(30.0, s), x + w, card2.bottom - px(8.0, s)), fs(11.0, s), 500, SUB, false);
    }
}

unsafe fn paint_stage(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let st = l.stage;
    let rad = px(14.0, s);
    if snap.phase == Phase::Error || snap.phase == Phase::Ended || snap.phase == Phase::Idle {
        fill_round(hdc, st, rad, STAGE);
    }
    if snap.render_needed {
        // 播放/缓冲/暂停/连接中：视频宿主子窗口覆盖舞台；黑底由子窗口提供。
        return;
    }
    let cx = (st.left + st.right) / 2;
    let cy = (st.top + st.bottom) / 2;
    let sw = st.right - st.left;
    match snap.phase {
        Phase::Error => {
            draw_warning_icon(hdc, ui, cx, cy - px(86.0, s), px(48.0, s));
            draw_text_aligned(ui, hdc, "播放遇到问题", rc(st.left, cy - px(50.0, s), st.right, cy - px(18.0, s)), fs(20.0, s), 800, 0xFFFFFF, 1);
            let msg = snap.error.clone().unwrap_or_else(|| "播放失败，请重试。".into());
            let mw = (sw - 2 * px(52.0, s)).max(120);
            draw_text_wrap(ui, hdc, &msg, rc(cx - mw / 2, cy - px(12.0, s), cx + mw / 2, cy + px(66.0, s)), fs(13.0, s), 500, 0xCBD5E1, true);
            let hover = ui.hover == HitId::Retry;
            draw_button(hdc, ui, l.btn_retry, "重试", BtnIcon::None, true, hover, true, true, s);
            draw_text_aligned(
                ui,
                hdc,
                &format!("也可在手机上重新选择「{}」", snap.config.device_name),
                rc(st.left, l.btn_retry.bottom + px(10.0, s), st.right, l.btn_retry.bottom + px(32.0, s)),
                fs(12.0, s),
                500,
                0x94A3B8,
                1,
            );
            if let Some(code) = &snap.error_code {
                draw_text_aligned(
                    ui,
                    hdc,
                    &format!("错误代码：{}", code),
                    rc(st.left, st.bottom - px(28.0, s), st.right, st.bottom - px(10.0, s)),
                    fs(10.5, s),
                    500,
                    0x64748B,
                    1,
                );
            }
        }
        Phase::Ended => {
            draw_check_icon(hdc, cx, cy - px(58.0, s), px(24.0, s));
            draw_text_aligned(ui, hdc, "播放结束", rc(st.left, cy - px(24.0, s), st.right, cy + px(6.0, s)), fs(22.0, s), 800, 0xFFFFFF, 1);
            if !snap.title.is_empty() {
                draw_text_aligned(ui, hdc, &snap.title, rc(st.left + px(24.0, s), cy + px(10.0, s), st.right - px(24.0, s), cy + px(34.0, s)), fs(14.0, s), 500, 0xCBD5E1, 1);
            }
            draw_text_aligned(
                ui,
                hdc,
                &format!("点击下方「重播」，或在手机上重新选择「{}」", snap.config.device_name),
                rc(st.left + px(12.0, s), cy + px(46.0, s), st.right - px(12.0, s), cy + px(68.0, s)),
                fs(12.0, s),
                500,
                0x94A3B8,
                1,
            );
        }
        _ => {
            if snap.uri.is_empty() {
                draw_cast_icon(hdc, ui, cx, cy - px(84.0, s), px(86.0, s), 0xE2E8F0, 0x38BDF8);
                draw_text_aligned(ui, hdc, "等待手机投屏", rc(st.left, cy - px(28.0, s), st.right, cy + px(6.0, s)), fs(25.0, s), 800, 0xFFFFFF, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "手机与电脑连接同一个 Wi‑Fi",
                    rc(st.left, cy + px(10.0, s), st.right, cy + px(34.0, s)),
                    fs(14.0, s),
                    500,
                    0xCBD5E1,
                    1,
                );
                let chip_text = format!("在视频 App 点「TV / 投屏」→ 选择「{}」", snap.config.device_name);
                let cp = fs(13.5, s);
                let tw = measure_text(ui, hdc, &chip_text, cp, 700);
                let chip_w = (tw + px(36.0, s)).min(sw - px(28.0, s));
                let chip = rc(cx - chip_w / 2, cy + px(40.0, s), cx + chip_w / 2, cy + px(74.0, s));
                fill_round(hdc, chip, (chip.bottom - chip.top) / 2, 0x1E3A8A);
                stroke_round(hdc, chip, (chip.bottom - chip.top) / 2, 0x3B82F6, 1);
                draw_text_aligned(ui, hdc, &chip_text, rc(chip.left + px(10.0, s), chip.top, chip.right - px(10.0, s), chip.bottom), cp, 700, 0xE0F2FE, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "支持视频 App 的 DLNA 投屏；iPhone 屏幕镜像需 AirPlay，不在支持范围",
                    rc(st.left + px(12.0, s), cy + px(88.0, s), st.right - px(12.0, s), cy + px(110.0, s)),
                    fs(11.5, s),
                    500,
                    0x94A3B8,
                    1,
                );
            } else {
                draw_cast_icon(hdc, ui, cx, cy - px(48.0, s), px(56.0, s), 0xE2E8F0, 0x38BDF8);
                draw_text_aligned(ui, hdc, &snap.title, rc(st.left + px(24.0, s), cy - px(2.0, s), st.right - px(24.0, s), cy + px(28.0, s)), fs(21.0, s), 700, 0xFFFFFF, 1);
                draw_text_aligned(ui, hdc, &snap.detail, rc(st.left + px(20.0, s), cy + px(34.0, s), st.right - px(20.0, s), cy + px(58.0, s)), fs(13.5, s), 500, 0xCBD5E1, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "点击下方「播放」继续，或在手机上重新发起投屏",
                    rc(st.left + px(16.0, s), cy + px(64.0, s), st.right - px(16.0, s), cy + px(86.0, s)),
                    fs(12.0, s),
                    500,
                    0x94A3B8,
                    1,
                );
            }
        }
    }
}

unsafe fn paint_progress(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout, dark: bool, s: f32) {
    let enabled = seekable(snap);
    let pos = ui.drag_progress_ms.unwrap_or(snap.position_ms).clamp(0, snap.duration_ms.max(0));
    let ratio = if snap.duration_ms > 0 { (pos as f32 / snap.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
    let cur_col = if dark { 0xCBD5E1 } else if enabled { TEXT } else { MUTED };
    let tot_col = if dark { 0x94A3B8 } else if snap.duration_ms > 0 { SUB } else { MUTED };
    draw_text_aligned(ui, hdc, &format_clock(pos), l.time_cur, fs(11.5, s), 600, cur_col, 0);
    let total_text = if snap.duration_ms > 0 {
        format_clock(snap.duration_ms)
    } else if !snap.uri.is_empty() {
        "直播".to_string()
    } else {
        "--:--".to_string()
    };
    draw_text_aligned(ui, hdc, &total_text, l.time_tot, fs(11.5, s), 500, tot_col, 2);

    let tr = l.progress_track;
    let th = tr.bottom - tr.top;
    let track_col = if dark { TRACK_DARK } else { TRACK_LIGHT };
    fill_round(hdc, tr, th / 2, track_col);
    if enabled && ratio > 0.0 {
        let fw = (((tr.right - tr.left) as f32) * ratio) as i32;
        if fw > 2 {
            let fill_r = rc(tr.left, tr.top, tr.left + fw.max(th), tr.bottom);
            fill_round(hdc, fill_r, th / 2, if dark { 0x38BDF8 } else { ACCENT });
        }
    }
    if enabled {
        let hx = tr.left + (((tr.right - tr.left) as f32) * ratio) as i32;
        let cy = (tr.top + tr.bottom) / 2;
        let hr = px(if ui.drag == Some(crate::win_ui::DragKind::Progress) { 8.0 } else { 7.0 }, s).max(5);
        fill_ellipse(hdc, hx, cy, hr, hr, if dark { 0x38BDF8 } else { ACCENT });
        fill_ellipse(hdc, hx, cy, (hr * 35 / 100).max(2), (hr * 35 / 100).max(2), 0xFFFFFF);
    }
}

unsafe fn paint_volume(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout, dark: bool, s: f32) {
    let bg_hover = if dark { 0x334155 } else { SOFT_HOVER };
    if ui.hover == HitId::Mute || (ui.drag == Some(crate::win_ui::DragKind::Volume) && false) {
        fill_round(hdc, l.btn_mute, px(9.0, s), bg_hover);
    }
    draw_speaker_icon(hdc, l.btn_mute, if dark { 0xE2E8F0 } else { 0x475569 }, snap.mute);
    let tr = l.volume_track;
    let th = tr.bottom - tr.top;
    let vol = ui.drag_volume.unwrap_or(snap.volume).clamp(0, 100);
    let ratio = vol as f32 / 100.0;
    fill_round(hdc, tr, th / 2, if dark { TRACK_DARK } else { TRACK_LIGHT });
    if ratio > 0.0 && !snap.mute {
        let fw = (((tr.right - tr.left) as f32) * ratio) as i32;
        if fw > 2 {
            fill_round(hdc, rc(tr.left, tr.top, tr.left + fw.max(th), tr.bottom), th / 2, if dark { 0x38BDF8 } else { ACCENT });
        }
    }
    let hx = tr.left + (((tr.right - tr.left) as f32) * ratio) as i32;
    let cy = (tr.top + tr.bottom) / 2;
    let hr = px(5.5, s).max(4);
    fill_ellipse(hdc, hx, cy, hr, hr, if snap.mute { if dark { 0x64748B } else { 0xB6C2D2 } } else if dark { 0x38BDF8 } else { ACCENT });
}

unsafe fn title_text(snap: &Snapshot) -> String {
    if !snap.title.is_empty() {
        snap.title.clone()
    } else {
        "暂无播放内容".into()
    }
}

unsafe fn paint_controls(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    if l.fullscreen {
        paint_progress(hdc, ui, snap, l, true, s);
        let t = title_text(snap);
        let tr = rc(l.title.left, l.title.top, l.title.right, l.title.bottom);
        draw_text_aligned(ui, hdc, &truncate_chars(&t, 70), tr, fs(13.0, s), 600, 0xE2E8F0, 0);
        // 右侧显示当前状态
        let detail = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) {
            Some(snap.detail.clone())
        } else {
            None
        };
        if let Some(d) = detail {
            draw_text_aligned(ui, hdc, &d, tr, fs(12.0, s), 600, 0xFBBF24, 2);
        }
        let (label, icon, play_on, play_hover) = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting) {
            ("连接中…", BtnIcon::None, false, false)
        } else if matches!(snap.phase, Phase::Playing | Phase::Buffering) {
            ("暂停", BtnIcon::Pause, true, ui.hover == HitId::Play)
        } else if snap.phase == Phase::Paused {
            ("播放", BtnIcon::Play, true, ui.hover == HitId::Play)
        } else if snap.phase == Phase::Error {
            ("重试", BtnIcon::Play, true, ui.hover == HitId::Play)
        } else if snap.phase == Phase::Ended {
            ("重播", BtnIcon::Play, true, ui.hover == HitId::Play)
        } else {
            ("播放", BtnIcon::Play, true, ui.hover == HitId::Play)
        };
        let play_enabled = play_clickable(snap);
        draw_button(hdc, ui, l.btn_play, label, icon, true, play_hover, play_enabled && play_on, true, s);
        draw_button(hdc, ui, l.btn_stop, "停止", BtnIcon::Stop, false, ui.hover == HitId::Stop, stop_clickable(snap), true, s);
        paint_volume(hdc, ui, snap, l, true, s);
        draw_button(hdc, ui, l.btn_full, "退出全屏", BtnIcon::None, false, ui.hover == HitId::Full, true, true, s);
    } else {
        let t = title_text(snap);
        draw_text_aligned(ui, hdc, &t, l.title, fs(14.5, s), 700, if snap.uri.is_empty() { SUB } else { TEXT }, 0);
        // 来源/实时状态
        let (right_text, right_color) = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) {
            (snap.detail.clone(), if snap.phase == Phase::Reconnecting { AMBER } else { ACCENT })
        } else if !snap.uri.is_empty() {
            (format!("来自 {}", snap.uri_host), SUB)
        } else {
            ("等待手机投屏".to_string(), SUB)
        };
        draw_text_aligned(ui, hdc, &right_text, l.source, fs(12.0, s), if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) { 700 } else { 500 }, right_color, 2);

        paint_progress(hdc, ui, snap, l, false, s);

        let (label, icon, play_enabled) = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting) {
            ("连接中…", BtnIcon::None, false)
        } else if matches!(snap.phase, Phase::Playing | Phase::Buffering) {
            ("暂停", BtnIcon::Pause, true)
        } else if snap.phase == Phase::Paused {
            ("播放", BtnIcon::Play, true)
        } else if snap.phase == Phase::Error {
            ("重试", BtnIcon::Play, true)
        } else if snap.phase == Phase::Ended {
            ("重播", BtnIcon::Play, true)
        } else {
            ("播放", BtnIcon::Play, true)
        };
        let pe = play_enabled && play_clickable(snap);
        draw_button(hdc, ui, l.btn_play, label, icon, true, ui.hover == HitId::Play, pe, false, s);
        draw_button(hdc, ui, l.btn_stop, "停止", BtnIcon::Stop, false, ui.hover == HitId::Stop, stop_clickable(snap), false, s);
        paint_volume(hdc, ui, snap, l, false, s);
        draw_button(hdc, ui, l.btn_full, "全屏", BtnIcon::None, false, ui.hover == HitId::Full, true, false, s);
    }
}

unsafe fn paint_fullscreen_chrome(_hdc: HDC, _rt: &Arc<Runtime>, _ui: &mut Ui, _snap: &Snapshot, _l: &Layout) {
    // 全屏时底部控制栏背景与窗口一致；顶部由分隔线构成。
    // 具体控件在 paint_controls 中绘制。
}

#[allow(dead_code)]
fn _unused(rt: &Runtime) -> String {
    let _ = main_hwnd;
    one_line("", 1)
}
