//! Names of those who talk, over the game. An ordinary window that takes neither clicks nor focus.
use super::theme::{BACKGROUND, GREEN, TEXT, YELLOW};
use crate::{config::Corner, engine::Voices};
use anyhow::{Result, ensure};
use eframe::egui::Color32;
use std::{
    io,
    ptr::{null, null_mut},
    slice,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, RECT, SIZE},
        Graphics::Gdi::{
            AC_SRC_ALPHA, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_CALCRECT,
            DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
            DrawTextW, FW_SEMIBOLD, GdiFlush, GetMonitorInfoW, HBITMAP, HDC, HFONT,
            MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, SelectObject, SetBkColor,
            SetTextColor,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetForegroundWindow, HWND_TOPMOST, SW_HIDE,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow,
                ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::w,
};

// Sizes at 100% scaling.
const PADDING: f32 = 10.0;
const DOT: f32 = 8.0;
const LINE: f32 = 24.0;
const TEXT_WIDTH: f32 = 300.0;
const FONT: f32 = 15.0;
/// The distance to the edges of the screen.
const MARGIN: f32 = 16.0;
const OPACITY: f32 = 0.8;

pub(super) struct Overlay {
    window: HWND,
    shown: (Corner, Voices),
}

impl Overlay {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: the strings are valid, and "Static" is a class of Windows itself.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                w!("Static"),
                w!("walkie-talkie overlay"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        ensure!(!window.is_null(), io::Error::last_os_error());
        Ok(Self {
            window,
            shown: Default::default(),
        })
    }

    /// Shows who is talking, or hides the window when nobody is.
    pub(super) fn update(&mut self, corner: Corner, voices: &Voices) -> Result<()> {
        if self.shown.0 == corner && self.shown.1 == *voices {
            return Ok(());
        }
        self.shown = (corner, voices.clone());
        let mine = voices
            .mine
            .as_ref()
            .map(|to| (GREEN, format!("You → {to}")));
        let friends = voices.friends.as_ref().map(|from| (YELLOW, from.clone()));
        let lines: Vec<_> = mine.into_iter().chain(friends).collect();
        if corner == Corner::Off || lines.is_empty() {
            // SAFETY: the window is alive until `self` is dropped.
            unsafe { ShowWindow(self.window, SW_HIDE) };
            return Ok(());
        }
        self.show(corner, &lines)
    }

    /// Draws over the screen with the active window, which is most likely the game.
    fn show(&self, corner: Corner, lines: &[(Color32, String)]) -> Result<()> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut dpi_y) = (96, 96);
        // SAFETY: every pointer leads to a local variable of the expected type.
        let found = unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            GetMonitorInfoW(monitor, &mut info)
        };
        ensure!(found != 0, "Could not find the screen for the overlay");
        let scale = dpi as f32 / 96.0;
        let picture = Picture::draw(lines, scale)?;
        let SIZE { cx, cy } = picture.size;
        let (screen, margin) = (info.rcMonitor, (MARGIN * scale) as i32);
        let (left, top) = (screen.left + margin, screen.top + margin);
        let (right, bottom) = (screen.right - margin - cx, screen.bottom - margin - cy);
        let (x, y) = match corner {
            Corner::Off | Corner::TopLeft => (left, top),
            Corner::TopRight => (right, top),
            Corner::BottomLeft => (left, bottom),
            Corner::BottomRight => (right, bottom),
        };
        let blend = BLENDFUNCTION {
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        // SAFETY: the window and the picture are alive, and the picture is at least of this size.
        let shown = unsafe {
            UpdateLayeredWindow(
                self.window,
                null_mut(),
                &POINT { x, y },
                &picture.size,
                picture.dc,
                &POINT { x: 0, y: 0 },
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
                && SetWindowPos(
                    self.window,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                ) != 0
        };
        ensure!(shown, io::Error::last_os_error());
        Ok(())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: this thread created the window and destroys it once.
        unsafe { DestroyWindow(self.window) };
    }
}

/// An image in memory that Windows can put on the screen.
struct Picture {
    dc: HDC,
    bitmap: HBITMAP,
    font: HFONT,
    pixels: *mut u32,
    /// Pixels in a row; the image itself may be narrower.
    stride: usize,
    size: SIZE,
}

impl Picture {
    fn draw(lines: &[(Color32, String)], scale: f32) -> Result<Self> {
        let px = |size: f32| (size * scale).round() as i32;
        let text_left = px(2.0 * PADDING + DOT);
        let mut picture = Self::new(
            text_left + px(TEXT_WIDTH + PADDING),
            lines.len() as i32 * px(LINE) + px(PADDING),
            -px(FONT),
        )?;
        let mut right = 0;
        for (i, (_, line)) in (0..).zip(lines) {
            let top = px(PADDING / 2.0) + i * px(LINE);
            right = right.max(picture.write(line, text_left, top, px(TEXT_WIDTH), px(LINE)));
        }
        picture.size.cx = right + px(PADDING);
        // SAFETY: without it Windows may still be drawing the text.
        unsafe { GdiFlush() };
        picture.paint(lines, scale);
        Ok(picture)
    }

    fn new(cx: i32, cy: i32, font_height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cx,
                // Negative: the first row is the top one.
                biHeight: -cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = null_mut();
        // SAFETY: `info` describes the bitmap, and `drop` frees all three objects.
        let picture = unsafe {
            let dc = CreateCompatibleDC(null_mut());
            Self {
                dc,
                bitmap: CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0),
                font: CreateFontW(
                    font_height,
                    0,
                    0,
                    0,
                    FW_SEMIBOLD as i32,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    ANTIALIASED_QUALITY as u32,
                    0,
                    w!("Segoe UI"),
                ),
                pixels: pixels.cast(),
                stride: cx as usize,
                size: SIZE { cx, cy },
            }
        };
        ensure!(
            !picture.dc.is_null() && !picture.bitmap.is_null() && !picture.font.is_null(),
            "Could not draw the overlay"
        );
        // SAFETY: the objects were just created.
        unsafe {
            SelectObject(picture.dc, picture.bitmap);
            SelectObject(picture.dc, picture.font);
            SetTextColor(picture.dc, 0x00ff_ffff);
            SetBkColor(picture.dc, 0);
        }
        Ok(picture)
    }

    /// Writes white on black and returns the right edge of the text.
    fn write(&self, text: &str, left: i32, top: i32, width: i32, height: i32) -> i32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut place = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        let mut used = place;
        let format = DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER | DT_END_ELLIPSIS;
        let draw = |place: &mut RECT, format| {
            // SAFETY: the length is that of `text`; the text is not changed without DT_MODIFYSTRING.
            unsafe { DrawTextW(self.dc, text.as_ptr(), text.len() as i32, place, format) };
        };
        draw(&mut used, format | DT_CALCRECT);
        draw(&mut place, format);
        used.right.min(place.right)
    }

    /// Turns the brightness of the text into colors on a rounded see-through background.
    fn paint(&mut self, lines: &[(Color32, String)], scale: f32) {
        let (width, height) = (self.size.cx as f32, self.size.cy as f32);
        // SAFETY: the bitmap holds `stride` × `cy` pixels of 32 bits, and only `self` uses them.
        let pixels =
            unsafe { slice::from_raw_parts_mut(self.pixels, self.stride * self.size.cy as usize) };
        let line = (LINE * scale).round();
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let x = (i % self.stride) as f32 + 0.5;
            let y = (i / self.stride) as f32 + 0.5;
            let radius = 8.0 * scale;
            let dx = (radius - x).max(x - (width - radius)).max(0.0);
            let dy = (radius - y).max(y - (height - radius)).max(0.0);
            let inside = (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);

            let row = ((y - PADDING / 2.0 * scale) / line).max(0.0) as usize;
            let row = row.min(lines.len() - 1);
            let center = PADDING / 2.0 * scale + (row as f32 + 0.5) * line;
            let to_dot = (x - (PADDING + DOT / 2.0) * scale).hypot(y - center);
            let dot = (DOT / 2.0 * scale - to_dot + 0.5).clamp(0.0, 1.0);
            let text = (*pixel & 0xff) as f32 / 255.0;
            let (over, color) = if dot > 0.0 {
                (dot, lines[row].0)
            } else {
                (text, TEXT)
            };
            let alpha = inside * (OPACITY + (1.0 - OPACITY) * over);
            let mix = |back: u8, front: u8| {
                let color = f32::from(back) * (1.0 - over) + f32::from(front) * over;
                (color * alpha).round() as u8
            };
            *pixel = u32::from_be_bytes([
                (alpha * 255.0).round() as u8,
                mix(BACKGROUND.r(), color.r()),
                mix(BACKGROUND.g(), color.g()),
                mix(BACKGROUND.b(), color.b()),
            ]);
        }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: the objects are freed once; the context goes first, because it uses the others.
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
            DeleteObject(self.font);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_fits_the_text_and_has_a_dot() {
        let line = |text: &str| (GREEN, text.to_owned());
        let short = Picture::draw(&[line("Bob")], 1.0).unwrap();
        let long = Picture::draw(&[line(&"W".repeat(99)), line("Bob")], 1.0).unwrap();
        assert!(short.size.cx < 100, "{}", short.size.cx);
        assert!((300..=340).contains(&long.size.cx), "{}", long.size.cx);
        assert_eq!(long.size.cy - short.size.cy, LINE as i32);

        let at = |x: f32, y: f32| {
            // SAFETY: the point is inside the picture.
            let pixel = unsafe { *short.pixels.add(y as usize * short.stride + x as usize) };
            pixel.to_be_bytes()
        };
        let middle = (PADDING + LINE) / 2.0;
        assert_eq!(at(0.0, 0.0), [0; 4], "the corner is round");
        assert_eq!(at(3.0, middle)[0], (OPACITY * 255.0) as u8);
        let [r, g, b, _] = GREEN.to_array();
        assert_eq!(at(PADDING + DOT / 2.0, middle), [255, r, g, b]);
    }
}
