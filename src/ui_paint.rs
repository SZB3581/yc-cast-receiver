//! 主窗口自绘：布局计算、GDI 双缓冲绘制与命中测试。
use crate::config::PlaybackMode;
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

// Apple 风格中性色板：浅色底 #F5F5F7、纯白卡片、#1D1D1F 主文字、#6E6E73 次级文字、#D2D2D7 分隔线、#0071E3 强调蓝。
const BG_TOP: u32 = 0xFCFCFD;
const BG: u32 = 0xF5F5F7;
const CARD: u32 = 0xFFFFFF;
const HEAD_TOP: u32 = 0xFFFFFF;
const HEAD_BOTTOM: u32 = 0xFBFBFD;
const BORDER: u32 = 0xD2D2D7;
const HAIRLINE: u32 = 0xE5E5EA;
const TEXT: u32 = 0x1D1D1F;
const SUB: u32 = 0x6E6E73;
const MUTED: u32 = 0x86868B;
const ACCENT: u32 = 0x0071E3;
const ACCENT_D: u32 = 0x0062C4;
const ACCENT_HOVER: u32 = 0x0A7DF0;
const ACCENT_L: u32 = 0xEAF3FF;
const SOFT: u32 = 0xF2F2F7;
const SOFT_HOVER: u32 = 0xE6E6EC;
const STAGE: u32 = 0x000000;
const STAGE_2: u32 = 0x1D1D1F;
const HERO_TOP: u32 = 0x1C1C1E;
const HERO_BOTTOM: u32 = 0x000000;
const TRACK_LIGHT: u32 = 0xD2D2D7;
const TRACK_DARK: u32 = 0x48484A;
const GREEN: u32 = 0x34C759;
const GREEN_D: u32 = 0x1D7A3C;
const AMBER: u32 = 0xB25000;
const RED: u32 = 0xD70015;
const RED_BRIGHT: u32 = 0xFF453A;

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
    /// 侧栏「播放模式」卡片与三行选项（无侧栏或全屏时为零矩形）。
    pub mode_card: RECT,
    pub mode_rows: [RECT; 3],
    /// 授权不可用（试用到期/授权到期/授权失效）时显示整页授权提示，仅以下两个按钮可点。
    pub locked: bool,
    pub btn_copy: RECT,
    pub btn_activate: RECT,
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
        shift_rect(&mut self.mode_card, dx, dy);
        for r in &mut self.mode_rows {
            shift_rect(r, dx, dy);
        }
        if let Some(s) = &mut self.sidebar {
            shift_rect(s, dx, dy);
        }
        self
    }
}

#[inline]
pub fn px(v: f32, s: f32) -> i32 {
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
    // 授权不可用时一律以普通窗口展示整页授权提示（不进入全屏布局）。
    let locked = !snap.license.active;
    let fullscreen = fullscreen && !locked;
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
            mode_card: rc(0, 0, 0, 0),
            mode_rows: [rc(0, 0, 0, 0); 3],
            locked: false,
            btn_copy: rc(0, 0, 0, 0),
            btn_activate: rc(0, 0, 0, 0),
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
    let mode_card = sidebar.map(|side| mode_card_rect(side, s)).unwrap_or_else(|| rc(0, 0, 0, 0));
    let mode_rows = mode_row_rects(mode_card, s);
    let (btn_copy, btn_activate) = if locked {
        lock_buttons(lock_card_rect(cw, ch, s), s)
    } else {
        (rc(0, 0, 0, 0), rc(0, 0, 0, 0))
    };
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
        mode_card,
        mode_rows,
        locked,
        btn_copy,
        btn_activate,
    }
}

/// 授权页卡片与两个按钮的位置（居中于顶栏下方，随窗口尺寸缩放）。
fn lock_card_rect(cw: i32, ch: i32, s: f32) -> RECT {
    let header = px(60.0, s);
    let avail_h = (ch - header).max(1);
    let card_w = px(640.0, s).min(cw - px(32.0, s)).max(px(300.0, s));
    let card_h = px(474.0, s).min(avail_h - px(12.0, s)).max(px(300.0, s));
    let x = (cw - card_w) / 2;
    let y = header + ((avail_h - card_h) / 2).max(px(4.0, s));
    rc(x, y, x + card_w, y + card_h)
}

fn lock_buttons(card: RECT, s: f32) -> (RECT, RECT) {
    let pad = px(28.0, s);
    let by = card.top + pad + px(344.0, s);
    let bh = px(44.0, s);
    let bx = card.left + pad;
    let bw1 = px(204.0, s);
    let bw2 = px(168.0, s);
    let b1 = rc(bx, by, bx + bw1, by + bh);
    let b2 = rc(b1.right + px(12.0, s), by, b1.right + px(12.0, s) + bw2, by + bh);
    (b1, b2)
}

/// 侧栏「播放模式」卡片与三行选项的位置（与 paint_sidebar 共用）。
fn mode_card_rect(side: RECT, s: f32) -> RECT {
    let top = side.top + px(186.0, s) + px(12.0, s);
    rc(side.left, top, side.right, top + px(158.0, s))
}

fn mode_row_rects(card: RECT, s: f32) -> [RECT; 3] {
    let pad = px(12.0, s);
    let row_h = px(34.0, s);
    let gap = px(3.0, s);
    let top = card.top + px(38.0, s);
    let left = card.left + pad;
    let right = card.right - pad;
    [
        rc(left, top, right, top + row_h),
        rc(left, top + row_h + gap, right, top + 2 * row_h + gap),
        rc(left, top + 2 * (row_h + gap), right, top + 3 * row_h + 2 * gap),
    ]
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
    if l.locked {
        if inside(&l.btn_copy, x, y) {
            return HitId::CopyInfo;
        }
        if inside(&l.btn_activate, x, y) {
            return HitId::Activate;
        }
        return HitId::None;
    }
    if inside(&l.rename_btn, x, y) {
        return HitId::Rename;
    }
    for (i, row) in l.mode_rows.iter().enumerate() {
        if inside(row, x, y) {
            return match i {
                0 => HitId::ModeSingle,
                1 => HitId::ModeLoop,
                _ => HitId::ModeAutoNext,
            };
        }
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

fn lerp_hex(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |sh: u32| -> u32 {
        let ca = ((a >> sh) & 0xFF) as f32;
        let cb = ((b >> sh) & 0xFF) as f32;
        (ca + (cb - ca) * t).round().clamp(0.0, 255.0) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// 垂直渐变填充矩形：从 top 色平滑过渡到 bottom 色。
unsafe fn fill_vgrad(hdc: HDC, r: RECT, top: u32, bottom: u32) {
    let h = (r.bottom - r.top).max(1);
    for y in r.top..r.bottom {
        let t = (y - r.top) as f32 / h as f32;
        fill_rect(hdc, rc(r.left, y, r.right, y + 1), lerp_hex(top, bottom, t));
    }
}

/// 圆角垂直渐变：按圆角区域裁剪后逐行绘制，呈现柔和的光泽层次。
unsafe fn fill_round_grad(hdc: HDC, r: RECT, radius: i32, top: u32, bottom: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let d = (radius * 2).max(2);
    let rgn = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, d, d);
    if !rgn.is_null() {
        SelectClipRgn(hdc, rgn);
    }
    fill_vgrad(hdc, r, top, bottom);
    if !rgn.is_null() {
        SelectClipRgn(hdc, std::ptr::null_mut());
        DeleteObject(rgn as HGDIOBJ);
    }
}

/// 柔和投影：在浅色背景上以几层由浅入深的圆角矩形模拟卡片的下投影。
unsafe fn draw_soft_shadow(hdc: HDC, r: RECT, radius: i32) {
    let layers: [(i32, i32, u32); 4] = [(8, 3, 0xF0F0F4), (6, 2, 0xECECF1), (4, 1, 0xE8E8EE), (2, 0, 0xE3E3EA)];
    for (dy, grow, col) in layers {
        let rr = rc(r.left - grow, r.top + dy - grow / 2, r.right + grow, r.bottom + dy + grow);
        fill_round(hdc, rr, radius + grow, col);
    }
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
    if !enabled {
        // 禁用态：低对比度胶囊按钮，浅色/深色两套。
        if dark {
            fill_round(hdc, r, radius, 0x1F1F21);
            if !primary {
                stroke_round(hdc, r, radius, 0x2C2C2E, 1);
            }
        } else if primary {
            fill_round(hdc, r, radius, 0xE9E9ED);
        } else {
            fill_round(hdc, r, radius, 0xECECF0);
        }
        draw_button_content(hdc, ui, r, label, icon, if dark { 0x6E6E73 } else { 0xAEAEB2 }, s);
        return;
    }
    match (primary, dark) {
        (true, _) => {
            // 主按钮：苹果蓝渐变胶囊，悬停提亮，按压加深。
            let (top, bot) = if hovered { (0x2E9BFF, 0x0A7DF0) } else { (0x1A8CFF, 0x0071E3) };
            fill_round_grad(hdc, r, radius, top, bot);
            let fg = 0xFFFFFF;
            draw_button_content(hdc, ui, r, label, icon, fg, s);
        }
        (false, true) => {
            // 全屏控制栏上的玻璃胶囊按钮。
            fill_round(hdc, r, radius, if hovered { 0x48484A } else { 0x2C2C2E });
            stroke_round(hdc, r, radius, 0x5A5A5E, 1);
            draw_button_content(hdc, ui, r, label, icon, 0xF5F5F7, s);
        }
        (false, false) => {
            // 次级按钮：浅灰胶囊，悬停加深。
            fill_round(hdc, r, radius, if hovered { 0xDCDCE1 } else { 0xE8E8ED });
            draw_button_content(hdc, ui, r, label, icon, TEXT, s);
        }
    }
}

unsafe fn draw_button_content(hdc: HDC, ui: &mut Ui, r: RECT, label: &str, icon: BtnIcon, fg: u32, s: f32) {
    let text_px = fs(13.0, s);
    let weight = 600;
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
        let col = [0x0A84FFu32, 0x64D2FF, 0xBFE3FF][k];
        draw_arc_quad(hdc, ox, oy, r, col, arc_w);
    }
    fill_ellipse(hdc, ox, oy, ((size as f32) * 0.07) as i32, ((size as f32) * 0.07) as i32, 0x0A84FF);
    let _ = ui;
}

unsafe fn draw_warning_icon(hdc: HDC, ui: &mut Ui, cx: i32, cy: i32, size: i32) {
    let half = size / 2;
    let pts = [
        POINT { x: cx, y: cy - half },
        POINT { x: cx - half, y: cy + half * 8 / 10 },
        POINT { x: cx + half, y: cy + half * 8 / 10 },
    ];
    draw_polygon_fill(hdc, &pts, 0xFF9F0A);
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
    fill_ellipse(hdc, cx, cy, r, r, 0x34C759);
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
    if full {
        fill_rect(hdc, rc(0, 0, l.cw, l.ch), STAGE);
    } else {
        // 页面底色：接近纯白的柔和纵向渐变，衬托纯白卡片与留白。
        fill_vgrad(hdc, rc(0, 0, l.cw, l.ch), BG_TOP, BG);
    }
    if full {
        paint_fullscreen_chrome(hdc, rt, ui, snap, l);
    } else {
        paint_header(hdc, rt, ui, snap, l);
        if l.locked {
            paint_lock_page(hdc, ui, snap, l);
            return;
        }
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
    // 全屏控制栏：深色玻璃质感渐变，顶部细高光分隔线。
    fill_vgrad(mem, l.bar, 0x0A0A0C, 0x000000);
    fill_rect(mem, rc(l.bar.left, l.bar.top, l.bar.right, l.bar.top + 1), 0x2C2C2E);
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
                ("等待连接", 0xE8F8EE, 0x1D7A3C, 0x34C759)
            } else {
                ("已停止", 0xF2F2F7, 0x6E6E73, 0x8E8E93)
            }
        }
        Phase::Connecting => ("正在连接", 0xFFF4E5, 0xB25000, 0xFF9F0A),
        Phase::Playing => ("正在投屏", 0xE8F8EE, 0x1D7A3C, 0x34C759),
        Phase::Buffering => ("缓冲中", 0xFFF4E5, 0xB25000, 0xFF9F0A),
        Phase::Paused => ("已暂停", 0xEAF3FF, 0x0062C4, 0x0071E3),
        Phase::Reconnecting => ("重连中", 0xFFF4E5, 0xB25000, 0xFF9F0A),
        Phase::Error => ("播放失败", 0xFFECEB, 0xC4161C, 0xFF3B30),
        Phase::Ended => ("播放结束", 0xF2F2F7, 0x6E6E73, 0x8E8E93),
    }
}

unsafe fn paint_header(hdc: HDC, _rt: &Arc<Runtime>, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let hh = px(60.0, s);
    // 顶部导航栏：纯净白向下渐隐 + 1px 发丝线分隔。
    fill_vgrad(hdc, rc(0, 0, l.cw, hh), HEAD_TOP, HEAD_BOTTOM);
    fill_rect(hdc, rc(0, hh - 1, l.cw, hh), HAIRLINE);
    let m = px(20.0, s);
    let icon_sz = px(32.0, s);
    if ui.app_icon != 0 {
        let _ = DrawIconEx(hdc, m, (hh - icon_sz) / 2, ui.app_icon as HICON, icon_sz, icon_sz, 0, std::ptr::null_mut(), DI_NORMAL);
    }
    let bx = m + px(42.0, s);
    let brand = APP_NAME;
    let brand_px = fs(17.0, s);
    let bw = measure_text(ui, hdc, brand, brand_px, 700);
    let status_area = px(150.0, s);
    let brand_right = (bx + bw).min(l.cw - m - status_area);
    draw_text_aligned(ui, hdc, brand, rc(bx, 0, brand_right, hh), brand_px, 700, TEXT, 0);
    if brand_right >= bx + bw {
        let sx = bx + bw + px(12.0, s);
        let sub_right = l.cw - m - status_area;
        if sub_right - sx > px(60.0, s) {
            draw_text_aligned(ui, hdc, "DLNA 投屏接收端", rc(sx, 0, sub_right, hh), fs(12.0, s), 500, SUB, 0);
        }
    }

    let (label, bg, fg, dot) = if !snap.license.active {
        ("未授权", 0xFFECEB, 0xC4161C, 0xFF3B30)
    } else {
        status_style(snap)
    };
    let tp = fs(12.0, s);
    let tw = measure_text(ui, hdc, label, tp, 600);
    let pill_w = tw + px(40.0, s);
    let pill_h = px(30.0, s);
    let pill = rc(l.cw - m - pill_w, (hh - pill_h) / 2, l.cw - m, (hh - pill_h) / 2 + pill_h);
    fill_round(hdc, pill, pill_h / 2, bg);
    let r_dot = px(4.0, s).max(3);
    let dot_x = pill.left + px(15.0, s);
    let dot_y = pill.top + pill_h / 2;
    fill_ellipse(hdc, dot_x, dot_y, r_dot + px(2.5, s), r_dot + px(2.5, s), lerp_hex(bg, dot, 0.22));
    fill_ellipse(hdc, dot_x, dot_y, r_dot, r_dot, dot);
    draw_text_aligned(ui, hdc, label, rc(pill.left + px(25.0, s), pill.top, pill.right - px(10.0, s), pill.bottom), tp, 600, fg, 0);

    // 顶栏授权徽标（试用剩余天数 / 已授权有效期）：紧挨状态胶囊左侧的可点击胶囊按钮，
    // 点击弹出「本机信息与授权」对话框；绘制时记录命中矩形供鼠标点击/悬浮判断。
    ui.badge_hit = rc(0, 0, 0, 0);
    if snap.license.active {
        let licensed = snap.license.state == crate::license::LicenseState::Licensed;
        let badge = snap.license.badge_text();
        let bpx = fs(11.5, s);
        let bdw = measure_text(ui, hdc, &badge, bpx, 600);
        let bpad = px(12.0, s);
        let bw = bdw + 2 * bpad;
        let bh = px(28.0, s);
        let bxr = pill.left - px(10.0, s);
        let bxl = bxr - bw;
        if bxl > bx + bw + px(48.0, s) {
            let br = rc(bxl, (hh - bh) / 2, bxr, (hh - bh) / 2 + bh);
            let hovered = ui.hover == HitId::LicenseBadge;
            let bgc = if licensed {
                if hovered { 0xD6EFDD } else { 0xE8F5EC }
            } else if hovered {
                SOFT_HOVER
            } else {
                SOFT
            };
            let col = if licensed { GREEN_D } else if hovered { TEXT } else { SUB };
            fill_round(hdc, br, bh / 2, bgc);
            if hovered {
                stroke_round(hdc, br, bh / 2, if licensed { GREEN_D } else { ACCENT }, 1);
            }
            draw_text_aligned(ui, hdc, &badge, rc(bxl + bpad, br.top, bxr - bpad, br.bottom), bpx, 600, col, 1);
            ui.badge_hit = br;
        }
    }
}

/// 授权页中央的锁形图标。
unsafe fn draw_lock_glyph(hdc: HDC, cx: i32, cy: i32, size: i32, fg: u32) {
    let r = (size * 9 / 24).max(4);
    let thick = (size / 9).max(2);
    let ring_top = cy - size * 9 / 24;
    let ring = rc(cx - r, ring_top, cx + r, ring_top + 2 * r);
    stroke_round(hdc, ring, r, fg, thick);
    let bw = size * 16 / 24;
    let bh = size * 12 / 24;
    let body_top = cy - size / 24;
    let body = rc(cx - bw / 2, body_top, cx + bw / 2, body_top + bh);
    fill_round(hdc, body, (size / 6).max(2), fg);
    fill_ellipse(hdc, cx, body_top + bh / 2, (size / 20).max(2), (size / 20).max(2), 0xFFFFFF);
}

/// 授权不可用时的整页提示：清晰展示原因、机器码、申请信息与一键复制/输入授权码入口。
unsafe fn paint_lock_page(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let card = lock_card_rect(l.cw, l.ch, s);
    let rad = px(24.0, s);
    let pad = px(28.0, s);
    let inner_w = card.right - card.left - 2 * pad;
    let x = card.left + pad;
    draw_soft_shadow(hdc, card, rad);
    fill_round(hdc, card, rad, CARD);
    stroke_round(hdc, card, rad, HAIRLINE, 1);

    let icon_cy = card.top + pad + px(22.0, s);
    let icon_r = px(22.0, s).max(14);
    fill_ellipse(hdc, l.cw / 2, icon_cy, icon_r, icon_r, 0xFFECEB);
    draw_lock_glyph(hdc, l.cw / 2, icon_cy, px(26.0, s).max(16), RED);

    let title = snap.license.state.title();
    draw_text_aligned(
        ui,
        hdc,
        title,
        rc(x, card.top + pad + px(52.0, s), x + inner_w, card.top + pad + px(84.0, s)),
        fs(23.0, s),
        700,
        TEXT,
        1,
    );
    let sub = snap.license.lock_subtitle();
    draw_text_wrap(
        ui,
        hdc,
        &sub,
        rc(x, card.top + pad + px(88.0, s), x + inner_w, card.top + pad + px(124.0, s)),
        fs(13.0, s),
        500,
        SUB,
        true,
    );

    draw_text_aligned(
        ui,
        hdc,
        "本机机器码",
        rc(x, card.top + pad + px(130.0, s), x + inner_w, card.top + pad + px(148.0, s)),
        fs(11.5, s),
        600,
        SUB,
        1,
    );
    let mc_box = rc(x, card.top + pad + px(152.0, s), x + inner_w, card.top + pad + px(206.0, s));
    fill_round(hdc, mc_box, px(12.0, s), SOFT);
    stroke_round(hdc, mc_box, px(12.0, s), HAIRLINE, 1);
    draw_text_aligned(ui, hdc, &snap.license.machine_code, mc_box, fs(22.0, s), 700, TEXT, 1);
    draw_text_aligned(
        ui,
        hdc,
        "请将机器码与下方申请信息一起发送给我们，用于生成仅本机可用的授权码",
        rc(x, card.top + pad + px(212.0, s), x + inner_w, card.top + pad + px(230.0, s)),
        fs(11.0, s),
        500,
        MUTED,
        1,
    );

    // 信息四宫格：软件版本 / 设备名称 / 当前状态 / 联系邮箱
    let info_top = card.top + pad + px(238.0, s);
    let col_gap = px(16.0, s);
    let col_w = (inner_w - col_gap) / 2;
    let row_h = px(24.0, s);
    let cells = [
        ("软件版本", format!("v{}", crate::util::APP_VERSION), false, 0i32, 0i32),
        ("设备名称", snap.config.device_name.clone(), false, 1, 0),
        ("当前状态", snap.license.lock_status_brief(), true, 0, 1),
        ("联系邮箱", crate::license::SUPPORT_EMAIL.to_string(), false, 1, 1),
    ];
    for (label, value, danger, col, row) in cells {
        let cx0 = x + col * (col_w + col_gap);
        let cy0 = info_top + row * row_h;
        draw_text_aligned(
            ui,
            hdc,
            label,
            rc(cx0, cy0, cx0 + px(58.0, s), cy0 + row_h),
            fs(11.5, s),
            500,
            SUB,
            0,
        );
        let vcol = if danger {
            RED
        } else if label == "联系邮箱" {
            ACCENT
        } else {
            TEXT
        };
        draw_text_aligned(
            ui,
            hdc,
            &value,
            rc(cx0 + px(60.0, s), cy0, cx0 + col_w, cy0 + row_h),
            fs(12.0, s),
            600,
            vcol,
            0,
        );
    }

    let inst = format!(
        "请联系 {}，或发送邮件至 {}，获取本机专属授权码。点击「一键复制申请信息」后直接粘贴发送即可。",
        crate::license::SUPPORT_PROVIDER,
        crate::license::SUPPORT_EMAIL
    );
    draw_text_wrap(
        ui,
        hdc,
        &inst,
        rc(x, card.top + pad + px(292.0, s), x + inner_w, card.top + pad + px(336.0, s)),
        fs(12.0, s),
        500,
        TEXT,
        true,
    );

    let copied = ui.copied_until.is_some();
    draw_button(
        hdc,
        ui,
        l.btn_copy,
        if copied { "已复制申请信息" } else { "一键复制申请信息" },
        BtnIcon::None,
        true,
        ui.hover == HitId::CopyInfo,
        true,
        false,
        s,
    );
    draw_button(
        hdc,
        ui,
        l.btn_activate,
        "输入授权码激活",
        BtnIcon::None,
        false,
        ui.hover == HitId::Activate,
        true,
        false,
        s,
    );
    if copied {
        draw_text_aligned(
            ui,
            hdc,
            "已复制，请粘贴到邮件或聊天窗口发送",
            rc(l.btn_activate.right + px(12.0, s), l.btn_activate.top, card.right - pad, l.btn_activate.bottom),
            fs(11.5, s),
            500,
            GREEN_D,
            0,
        );
    }
    draw_text_aligned(
        ui,
        hdc,
        "收到授权码后点击「输入授权码激活」，粘贴授权码即可立即恢复投屏功能。",
        rc(x, card.top + pad + px(396.0, s), x + inner_w, card.top + pad + px(414.0, s)),
        fs(11.0, s),
        500,
        MUTED,
        1,
    );
}

unsafe fn paint_sidebar(hdc: HDC, rt: &Arc<Runtime>, ui: &mut Ui, snap: &Snapshot, side: RECT, s: f32) {
    let pad = px(16.0, s);
    let card_r = px(18.0, s);
    let x = side.left + pad;
    let w = side.right - side.left - 2 * pad;

    // 卡片 1：设备信息
    let card1_h = px(186.0, s);
    let card1 = rc(side.left, side.top, side.right, side.top + card1_h);
    draw_soft_shadow(hdc, card1, card_r);
    fill_round(hdc, card1, card_r, CARD);
    stroke_round(hdc, card1, card_r, HAIRLINE, 1);
    draw_text_aligned(ui, hdc, "本机设备名称", rc(x, card1.top + px(13.0, s), x + w, card1.top + px(32.0, s)), fs(12.0, s), 500, SUB, 0);
    let rename_btn = rename_btn_rect(side, s);
    let name_right = rename_btn.left - px(8.0, s);
    draw_text_aligned(ui, hdc, &snap.config.device_name, rc(x, card1.top + px(32.0, s), name_right, card1.top + px(66.0, s)), fs(23.0, s), 700, TEXT, 0);
    let rename_hover = ui.hover == HitId::Rename;
    let rr = (rename_btn.bottom - rename_btn.top) / 2;
    fill_round(hdc, rename_btn, rr, if rename_hover { ACCENT_L } else { SOFT });
    stroke_round(hdc, rename_btn, rr, if rename_hover { ACCENT } else { HAIRLINE }, 1);
    draw_text_aligned(
        ui,
        hdc,
        "修改名称",
        rename_btn,
        fs(11.5, s),
        600,
        if rename_hover { ACCENT_D } else { ACCENT },
        1,
    );
    draw_text_aligned(ui, hdc, "手机投屏列表中显示这个名字，可随时修改", rc(x, card1.top + px(68.0, s), x + w, card1.top + px(88.0, s)), fs(11.5, s), 500, SUB, 0);
    fill_rect(hdc, rc(x, card1.top + px(94.0, s), x + w, card1.top + px(95.0, s)), HAIRLINE);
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

    // 卡片 2：播放模式（三种模式单选，点击即刻生效并持久化）
    let mode_card = mode_card_rect(side, s);
    if mode_card.bottom <= side.bottom {
        draw_soft_shadow(hdc, mode_card, card_r);
        fill_round(hdc, mode_card, card_r, CARD);
        stroke_round(hdc, mode_card, card_r, HAIRLINE, 1);
        draw_text_aligned(
            ui,
            hdc,
            "播放模式",
            rc(x, mode_card.top + px(10.0, s), x + w, mode_card.top + px(32.0, s)),
            fs(15.0, s),
            700,
            TEXT,
            0,
        );
        let rows = mode_row_rects(mode_card, s);
        let modes = [PlaybackMode::Single, PlaybackMode::Loop, PlaybackMode::AutoNext];
        let hits = [HitId::ModeSingle, HitId::ModeLoop, HitId::ModeAutoNext];
        for (i, row) in rows.iter().enumerate() {
            let selected = snap.config.playback_mode == modes[i];
            let hovered = ui.hover == hits[i];
            if selected {
                fill_round(hdc, *row, px(10.0, s), ACCENT_L);
            } else if hovered {
                fill_round(hdc, *row, px(10.0, s), SOFT);
            }
            let rr = px(7.0, s).max(4);
            let rcy = (row.top + row.bottom) / 2;
            let rcx = row.left + px(16.0, s);
            fill_ellipse(hdc, rcx, rcy, rr, rr, if selected { ACCENT } else { CARD });
            stroke_ellipse(hdc, rcx, rcy, rr, rr, if selected { ACCENT } else { 0xC7C7CC }, if selected { 2 } else { 1 });
            if selected {
                fill_ellipse(hdc, rcx, rcy, rr * 52 / 100, rr * 52 / 100, 0xFFFFFF);
            }
            draw_text_aligned(
                ui,
                hdc,
                modes[i].label(),
                rc(row.left + px(32.0, s), row.top, row.right - px(6.0, s), row.bottom),
                fs(12.0, s),
                if selected { 600 } else { 500 },
                if selected { ACCENT_D } else { TEXT },
                0,
            );
        }
    }

    // 卡片 3：投屏步骤
    let card2 = rc(side.left, mode_card.bottom + px(12.0, s), side.right, side.bottom);
    if card2.bottom - card2.top < px(120.0, s) {
        return;
    }
    draw_soft_shadow(hdc, card2, card_r);
    fill_round(hdc, card2, card_r, CARD);
    stroke_round(hdc, card2, card_r, HAIRLINE, 1);
    draw_text_aligned(ui, hdc, "如何投屏", rc(x, card2.top + px(13.0, s), x + w, card2.top + px(36.0, s)), fs(15.0, s), 700, TEXT, 0);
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
        fill_ellipse(hdc, x + cr, ccy, cr, cr, if hot { ACCENT } else { 0xE8E8ED });
        draw_text_aligned(
            ui,
            hdc,
            num,
            rc(x, ccy - cr, x + 2 * cr, ccy + cr + 1),
            fs(11.0, s),
            600,
            if hot { 0xFFFFFF } else { SUB },
            1,
        );
        draw_text_aligned(
            ui,
            hdc,
            text,
            rc(x + px(26.0, s), sy, x + w, sy + step_h),
            fs(12.5, s),
            if hot { 600 } else { 500 },
            if hot { ACCENT_D } else { TEXT },
            0,
        );
        sy += step_h;
    }
    // 说明/排障提示：空间足够时绘制。
    let note_top = sy + px(6.0, s);
    if card2.bottom - note_top >= px(76.0, s) {
        fill_rect(hdc, rc(x, note_top, x + w, note_top + 1), HAIRLINE);
        draw_text_aligned(ui, hdc, "找不到设备？", rc(x, note_top + px(8.0, s), x + w, note_top + px(28.0, s)), fs(12.0, s), 600, TEXT, 0);
        let note = "确认 Windows 防火墙已允许本程序，并关闭手机代理/VPN 后重试。iPhone 控制中心的「屏幕镜像」使用 AirPlay，本软件不支持。";
        draw_text_wrap(ui, hdc, note, rc(x, note_top + px(30.0, s), x + w, card2.bottom - px(8.0, s)), fs(11.0, s), 500, SUB, false);
    }
}

/// 舞台居中柔光：以同心椭圆由外向内从深色过渡到低饱和蓝，营造 iPhone 发布页式的聚光层次。
unsafe fn draw_stage_glow(hdc: HDC, cx: i32, cy: i32, rx: i32, ry: i32) {
    let steps = 10;
    for k in (0..steps).rev() {
        let t = k as f32 / (steps - 1) as f32;
        let erx = (rx as f32 * (0.35 + 0.65 * t)) as i32;
        let ery = (ry as f32 * (0.35 + 0.65 * t)) as i32;
        let col = lerp_hex(0x0B2F55, 0x05070B, t);
        fill_ellipse(hdc, cx, cy, erx.max(1), ery.max(1), col);
    }
}

unsafe fn paint_stage(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout) {
    let s = l.s;
    let st = l.stage;
    let rad = px(18.0, s);
    if snap.phase == Phase::Error || snap.phase == Phase::Ended || snap.phase == Phase::Idle {
        fill_round_grad(hdc, st, rad, HERO_TOP, HERO_BOTTOM);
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
            draw_stage_glow(hdc, cx, cy - px(24.0, s), px(190.0, s), px(150.0, s));
            draw_warning_icon(hdc, ui, cx, cy - px(86.0, s), px(48.0, s));
            draw_text_aligned(ui, hdc, "播放遇到问题", rc(st.left, cy - px(50.0, s), st.right, cy - px(18.0, s)), fs(21.0, s), 700, 0xFFFFFF, 1);
            let msg = snap.error.clone().unwrap_or_else(|| "播放失败，请重试。".into());
            let mw = (sw - 2 * px(52.0, s)).max(120);
            draw_text_wrap(ui, hdc, &msg, rc(cx - mw / 2, cy - px(12.0, s), cx + mw / 2, cy + px(66.0, s)), fs(13.0, s), 500, 0xA1A1A6, true);
            let hover = ui.hover == HitId::Retry;
            draw_button(hdc, ui, l.btn_retry, "重试", BtnIcon::None, true, hover, true, true, s);
            draw_text_aligned(
                ui,
                hdc,
                &format!("也可在手机上重新选择「{}」", snap.config.device_name),
                rc(st.left, l.btn_retry.bottom + px(10.0, s), st.right, l.btn_retry.bottom + px(32.0, s)),
                fs(12.0, s),
                500,
                0x98989D,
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
                    0x6E6E73,
                    1,
                );
            }
        }
        Phase::Ended => {
            draw_stage_glow(hdc, cx, cy - px(20.0, s), px(180.0, s), px(130.0, s));
            draw_check_icon(hdc, cx, cy - px(58.0, s), px(24.0, s));
            draw_text_aligned(ui, hdc, "播放结束", rc(st.left, cy - px(24.0, s), st.right, cy + px(6.0, s)), fs(22.0, s), 700, 0xFFFFFF, 1);
            if !snap.title.is_empty() {
                draw_text_aligned(ui, hdc, &snap.title, rc(st.left + px(24.0, s), cy + px(10.0, s), st.right - px(24.0, s), cy + px(34.0, s)), fs(14.0, s), 500, 0xA1A1A6, 1);
            }
            draw_text_aligned(
                ui,
                hdc,
                &format!("点击下方「重播」，或在手机上重新选择「{}」", snap.config.device_name),
                rc(st.left + px(12.0, s), cy + px(46.0, s), st.right - px(12.0, s), cy + px(68.0, s)),
                fs(12.0, s),
                500,
                0x86868B,
                1,
            );
        }
        _ => {
            if snap.uri.is_empty() {
                draw_stage_glow(hdc, cx, cy - px(40.0, s), px(220.0, s), px(170.0, s));
                draw_cast_icon(hdc, ui, cx, cy - px(98.0, s), px(80.0, s), 0xF5F5F7, 0x0A84FF);
                draw_text_aligned(ui, hdc, "等待手机投屏", rc(st.left, cy - px(28.0, s), st.right, cy + px(6.0, s)), fs(26.0, s), 700, 0xFFFFFF, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "手机与电脑连接同一个 Wi‑Fi",
                    rc(st.left, cy + px(10.0, s), st.right, cy + px(34.0, s)),
                    fs(14.0, s),
                    500,
                    0xA1A1A6,
                    1,
                );
                let chip_text = format!("在视频 App 点「TV / 投屏」→ 选择「{}」", snap.config.device_name);
                let cp = fs(13.5, s);
                let tw = measure_text(ui, hdc, &chip_text, cp, 600);
                let chip_w = (tw + px(40.0, s)).min(sw - px(28.0, s));
                let chip = rc(cx - chip_w / 2, cy + px(40.0, s), cx + chip_w / 2, cy + px(74.0, s));
                fill_round_grad(hdc, chip, (chip.bottom - chip.top) / 2, 0x2E9BFF, 0x0071E3);
                draw_text_aligned(ui, hdc, &chip_text, rc(chip.left + px(12.0, s), chip.top, chip.right - px(12.0, s), chip.bottom), cp, 600, 0xFFFFFF, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "支持视频 App 的 DLNA 投屏；iPhone 屏幕镜像需 AirPlay，不在支持范围",
                    rc(st.left + px(12.0, s), cy + px(88.0, s), st.right - px(12.0, s), cy + px(110.0, s)),
                    fs(11.5, s),
                    500,
                    0x86868B,
                    1,
                );
            } else {
                draw_stage_glow(hdc, cx, cy, px(180.0, s), px(130.0, s));
                draw_cast_icon(hdc, ui, cx, cy - px(48.0, s), px(56.0, s), 0xF5F5F7, 0x0A84FF);
                draw_text_aligned(ui, hdc, &snap.title, rc(st.left + px(24.0, s), cy - px(2.0, s), st.right - px(24.0, s), cy + px(28.0, s)), fs(21.0, s), 600, 0xFFFFFF, 1);
                draw_text_aligned(ui, hdc, &snap.detail, rc(st.left + px(20.0, s), cy + px(34.0, s), st.right - px(20.0, s), cy + px(58.0, s)), fs(13.5, s), 500, 0xA1A1A6, 1);
                draw_text_aligned(
                    ui,
                    hdc,
                    "点击下方「播放」继续，或在手机上重新发起投屏",
                    rc(st.left + px(16.0, s), cy + px(64.0, s), st.right - px(16.0, s), cy + px(86.0, s)),
                    fs(12.0, s),
                    500,
                    0x86868B,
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
    let cur_col = if dark { 0xF5F5F7 } else if enabled { TEXT } else { MUTED };
    let tot_col = if dark { 0xA1A1A6 } else if snap.duration_ms > 0 { SUB } else { MUTED };
    draw_text_aligned(ui, hdc, &format_clock(pos), l.time_cur, fs(11.5, s), 500, cur_col, 0);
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
            if dark {
                fill_round_grad(hdc, fill_r, th / 2, 0x5AC8FA, 0x0A84FF);
            } else {
                fill_round_grad(hdc, fill_r, th / 2, 0x2E9BFF, 0x0071E3);
            }
        }
    }
    if enabled {
        let hx = tr.left + (((tr.right - tr.left) as f32) * ratio) as i32;
        let cy = (tr.top + tr.bottom) / 2;
        let hr = px(if ui.drag == Some(crate::win_ui::DragKind::Progress) { 8.0 } else { 7.0 }, s).max(5);
        // 白色滑块 + 强调色描边，拖拽时略微放大，状态清晰。
        fill_ellipse(hdc, hx, cy + 1, hr, hr, if dark { 0x000000 } else { 0xC9C9CF });
        fill_ellipse(hdc, hx, cy, hr, hr, 0xFFFFFF);
        stroke_ellipse(hdc, hx, cy, hr, hr, if dark { 0x0A84FF } else { ACCENT }, 2);
    }
}

unsafe fn paint_volume(hdc: HDC, ui: &mut Ui, snap: &Snapshot, l: &Layout, dark: bool, s: f32) {
    if ui.hover == HitId::Mute {
        fill_round(hdc, l.btn_mute, px(10.0, s), if dark { 0x3A3A3C } else { SOFT_HOVER });
    }
    draw_speaker_icon(hdc, l.btn_mute, if dark { 0xF5F5F7 } else { 0x3A3A3C }, snap.mute);
    let tr = l.volume_track;
    let th = tr.bottom - tr.top;
    let vol = ui.drag_volume.unwrap_or(snap.volume).clamp(0, 100);
    let ratio = vol as f32 / 100.0;
    fill_round(hdc, tr, th / 2, if dark { TRACK_DARK } else { TRACK_LIGHT });
    if ratio > 0.0 && !snap.mute {
        let fw = (((tr.right - tr.left) as f32) * ratio) as i32;
        if fw > 2 {
            let fill_r = rc(tr.left, tr.top, tr.left + fw.max(th), tr.bottom);
            if dark {
                fill_round_grad(hdc, fill_r, th / 2, 0x5AC8FA, 0x0A84FF);
            } else {
                fill_round_grad(hdc, fill_r, th / 2, 0x2E9BFF, 0x0071E3);
            }
        }
    }
    let hx = tr.left + (((tr.right - tr.left) as f32) * ratio) as i32;
    let cy = (tr.top + tr.bottom) / 2;
    let hr = px(5.5, s).max(4);
    let knob = if snap.mute { if dark { 0x98989D } else { 0xB8B8BE } } else { 0xFFFFFF };
    fill_ellipse(hdc, hx, cy, hr, hr, knob);
    if !snap.mute {
        stroke_ellipse(hdc, hx, cy, hr, hr, if dark { 0x0A84FF } else { ACCENT }, 1);
    }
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
        draw_text_aligned(ui, hdc, &truncate_chars(&t, 70), tr, fs(13.0, s), 600, 0xF5F5F7, 0);
        // 右侧显示当前状态
        let detail = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) {
            Some(snap.detail.clone())
        } else {
            None
        };
        if let Some(d) = detail {
            draw_text_aligned(ui, hdc, &d, tr, fs(12.0, s), 600, 0xFFD60A, 2);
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
        draw_text_aligned(ui, hdc, &t, l.title, fs(15.0, s), 600, if snap.uri.is_empty() { SUB } else { TEXT }, 0);
        // 来源/实时状态
        let (right_text, right_color) = if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) {
            (snap.detail.clone(), if snap.phase == Phase::Reconnecting { AMBER } else { ACCENT })
        } else if !snap.uri.is_empty() {
            (format!("来自 {}", snap.uri_host), SUB)
        } else {
            ("等待手机投屏".to_string(), SUB)
        };
        draw_text_aligned(ui, hdc, &right_text, l.source, fs(12.0, s), if matches!(snap.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering) { 600 } else { 500 }, right_color, 2);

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

/// 暂停覆盖层中央圆形播放按钮的命中判定（与 paint_pause_overlay 使用相同半径）。
pub fn pause_in_button(w: i32, h: i32, x: i32, y: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let r = w.min(h) as f32 * 0.34;
    let dx = x as f32 - cx;
    let dy = y as f32 - cy;
    dx * dx + dy * dy <= r * r
}

/// 可分离盒模糊（BGRA 像素），用于暂停按钮的虚化背景。
fn box_blur_bgra(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    let mut tmp = vec![0u8; src.len()];
    let mut dst = vec![0u8; src.len()];
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius).min(w - 1);
            let n = (x1 - x0 + 1) as f32;
            for sx in x0..=x1 {
                let i = row + sx * 4;
                for ch in 0..4 {
                    acc[ch] += src[i + ch] as f32;
                }
            }
            let o = row + x * 4;
            for ch in 0..4 {
                tmp[o + ch] = (acc[ch] / n) as u8;
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            let y0 = y.saturating_sub(radius);
            let y1 = (y + radius).min(h - 1);
            let n = (y1 - y0 + 1) as f32;
            for sy in y0..=y1 {
                let i = (sy * w + x) * 4;
                for ch in 0..4 {
                    acc[ch] += tmp[i + ch] as f32;
                }
            }
            let o = (y * w + x) * 4;
            for ch in 0..4 {
                dst[o + ch] = (acc[ch] / n) as u8;
            }
        }
    }
    dst
}

/// 暂停态中央虚化播放按钮：抓取当前画面区域做盒模糊并暗化，叠加半透明圆形播放按钮。
/// 通过分层窗口的 per-pixel alpha 提交，仅覆盖视频中心的小块区域，不影响全屏底部控制栏。
pub unsafe fn paint_pause_overlay(hwnd: HWND, main: HWND, rect: &RECT, _snap: &Snapshot) {
    use std::ffi::c_void;
    use std::mem::size_of;

    let w = (rect.right - rect.left).max(32);
    let h = (rect.bottom - rect.top).max(32);
    let mem = CreateCompatibleDC(std::ptr::null_mut());
    if mem.is_null() {
        return;
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h; // top-down DIB
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;

    let mut dst_bits: *mut c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut dst_bits, std::ptr::null_mut(), 0);
    if bmp.is_null() || dst_bits.is_null() {
        DeleteDC(mem);
        return;
    }
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    // 抓取主窗口对应客户区的屏幕画面作为虚化底图；失败时退化为深色渐变背景。
    let screen_dc = GetDC(std::ptr::null_mut());
    let src_mem = CreateCompatibleDC(screen_dc);
    let mut src_bits: *mut c_void = std::ptr::null_mut();
    let src_bmp = CreateDIBSection(src_mem, &bi, DIB_RGB_COLORS, &mut src_bits, std::ptr::null_mut(), 0);
    let mut blurred: Option<Vec<u8>> = None;
    if !screen_dc.is_null() && !src_mem.is_null() && !src_bmp.is_null() && !src_bits.is_null() {
        let mut pt = POINT { x: rect.left, y: rect.top };
        ClientToScreen(main, &mut pt);
        if BitBlt(src_mem, 0, 0, w, h, screen_dc, pt.x, pt.y, SRCCOPY) != 0 {
            let raw = std::slice::from_raw_parts(src_bits as *const u8, (w * h * 4) as usize);
            let radius = (w as usize / 28).clamp(3, 8);
            blurred = Some(box_blur_bgra(raw, w as usize, h as usize, radius));
        }
    }
    if !src_bmp.is_null() {
        DeleteObject(src_bmp as HGDIOBJ);
    }
    if !src_mem.is_null() {
        DeleteDC(src_mem);
    }
    if !screen_dc.is_null() {
        ReleaseDC(std::ptr::null_mut(), screen_dc);
    }

    let out = std::slice::from_raw_parts_mut(dst_bits as *mut u8, (w * h * 4) as usize);
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let halo_r = w.min(h) as f32 * 0.49;
    let btn_r = w.min(h) as f32 * 0.31;
    let tri_h = btn_r * 0.56;
    let tri_left = cx - btn_r * 0.30;
    let tri_right = cx + btn_r * 0.62;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let bg_a = if dist <= halo_r - 2.0 {
                225.0
            } else if dist >= halo_r + 2.0 {
                0.0
            } else {
                225.0 * (halo_r + 2.0 - dist) / 4.0
            };
            if bg_a <= 0.0 {
                out[i] = 0;
                out[i + 1] = 0;
                out[i + 2] = 0;
                out[i + 3] = 0;
                continue;
            }
            let (br, bg, bb) = match &blurred {
                Some(b) => (b[i + 2] as f32, b[i + 1] as f32, b[i] as f32),
                None => (24.0, 34.0, 58.0),
            };
            let mut r = br * 0.42;
            let mut g = bg * 0.42;
            let mut b = bb * 0.48;
            let mut a = bg_a;
            if dist <= btn_r {
                if btn_r - dist < 2.0 {
                    r = 255.0;
                    g = 255.0;
                    b = 255.0;
                    a = a.max(235.0);
                } else {
                    // 磨砂半透明圆形按钮
                    r = r * 0.18 + 255.0 * 0.82;
                    g = g * 0.18 + 255.0 * 0.82;
                    b = b * 0.18 + 255.0 * 0.82;
                    a = a.max(215.0);
                }
                let fx = x as f32;
                if fx >= tri_left
                    && fx <= tri_right
                    && dy.abs() / tri_h <= 1.0 - (fx - tri_left) / (tri_right - tri_left)
                {
                    r = 255.0;
                    g = 255.0;
                    b = 255.0;
                    a = 255.0;
                }
            }
            let af = a / 255.0;
            out[i] = (b * af) as u8;
            out[i + 1] = (g * af) as u8;
            out[i + 2] = (r * af) as u8;
            out[i + 3] = a as u8;
        }
    }
    let size = SIZE { cx: w, cy: h };
    let pt0 = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(hwnd, std::ptr::null_mut(), std::ptr::null(), &size, mem, &pt0, 0, &blend, ULW_ALPHA);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
}
