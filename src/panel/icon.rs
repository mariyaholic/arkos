//! Arkos icon rasterization for the viewport, navbar and Windows title icons.

use super::theme::DARK;
use eframe::egui::{self, ColorImage, IconData, TextureHandle, TextureOptions};

pub const SVG: &str = include_str!("../../assets/arkos-icon.svg");
pub const LARGE_SIZE: usize = 32;
pub const SMALL_SIZE: usize = 16;

pub fn large_rgba() -> Vec<u8> {
    rasterize(LARGE_SIZE)
}

pub fn small_rgba() -> Vec<u8> {
    rasterize(SMALL_SIZE)
}

pub fn window_icon() -> IconData {
    IconData {
        rgba: large_rgba(),
        width: LARGE_SIZE as u32,
        height: LARGE_SIZE as u32,
    }
}

pub fn logo_texture(ctx: &egui::Context) -> TextureHandle {
    let image = ColorImage::from_rgba_unmultiplied([LARGE_SIZE; 2], &large_rgba());
    ctx.load_texture("arkos-logo", image, TextureOptions::LINEAR)
}

fn rasterize(side: usize) -> Vec<u8> {
    const SAMPLES: usize = 4;
    let mut rgba = Vec::with_capacity(side * side * 4);
    let step = 32.0 / (side * SAMPLES) as f32;
    for y in 0..side {
        for x in 0..side {
            let mut sum = [0u32; 3];
            let mut covered = 0;
            for sample in 0..SAMPLES * SAMPLES {
                let sample_extent =
                    |pixel, offset| ((pixel * SAMPLES + offset) as f32 + 0.5) * step;
                let x = sample_extent(x, sample % SAMPLES);
                let y = sample_extent(y, sample / SAMPLES);
                let dx = x - x.clamp(7.0, 25.0);
                let dy = y - y.clamp(7.0, 25.0);
                if dx * dx + dy * dy > 49.0 {
                    continue;
                }
                let color = color_at(x, y);
                for (total, channel) in sum.iter_mut().zip(color.to_array()) {
                    *total += u32::from(channel);
                }
                covered += 1;
            }
            rgba.extend(sum.map(|total| (total / covered.max(1)) as u8));
            rgba.push((covered * 255 / (SAMPLES * SAMPLES) as u32) as u8);
        }
    }
    rgba
}

fn color_at(x: f32, y: f32) -> egui::Color32 {
    let right = (18.0..24.0).contains(&x);
    match y {
        8.0..15.0 if right => DARK.gold_bright,
        8.0..24.0 if (8.0..16.0).contains(&x) => DARK.bg_ground,
        17.0..24.0 if right => DARK.bg_ground,
        6.0..26.0 if (6.0..26.0).contains(&x) => DARK.gold,
        _ => DARK.bg_deepest,
    }
}

#[cfg(windows)]
pub(crate) use windows::WindowIcons;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, EnumThreadWindows, GetWindowTextW, IsWindow, SendMessageW, HICON,
        ICON_BIG, ICON_SMALL, WM_GETICON, WM_SETICON,
    };

    pub(crate) struct WindowIcons {
        hwnd: HWND,
        icons: [(u32, HICON, HICON); 2],
    }

    impl WindowIcons {
        pub(crate) fn install() -> Option<Self> {
            unsafe extern "system" fn find_arkos(hwnd: HWND, result: LPARAM) -> BOOL {
                let mut title = [0u16; 32];
                // The callback receives a live HWND and a pointer to the caller's result slot.
                let len = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
                if len == 5 && title[..5] == [65, 114, 107, 111, 115] {
                    unsafe { *(result as *mut HWND) = hwnd };
                    return 0;
                }
                1
            }

            // The winit window belongs to this thread. Enumeration is synchronous.
            let mut hwnd: HWND = null_mut();
            unsafe {
                EnumThreadWindows(
                    GetCurrentThreadId(),
                    Some(find_arkos),
                    (&mut hwnd as *mut HWND) as LPARAM,
                );
            }
            if hwnd.is_null() {
                return None;
            }
            let icons = [(ICON_BIG, LARGE_SIZE), (ICON_SMALL, SMALL_SIZE)].map(|(kind, size)| {
                let icon = create_icon(size, rasterize(size));
                let previous = if icon.is_null() {
                    null_mut()
                } else {
                    // WM_SETICON borrows the new icon for the lifetime of the window.
                    unsafe {
                        SendMessageW(hwnd, WM_SETICON, kind as usize, icon as LPARAM) as HICON
                    }
                };
                (kind, icon, previous)
            });
            Some(Self { hwnd, icons })
        }
    }

    impl Drop for WindowIcons {
        fn drop(&mut self) {
            for (kind, icon, previous) in self.icons {
                if icon.is_null() {
                    continue;
                }
                // Restore winit's icon when our handle is still installed.
                unsafe {
                    let hwnd = self.hwnd;
                    let kind = kind as usize;
                    if IsWindow(hwnd) != 0
                        && SendMessageW(hwnd, WM_GETICON, kind, 0) as HICON == icon
                    {
                        SendMessageW(hwnd, WM_SETICON, kind, previous as LPARAM);
                    }
                    DestroyIcon(icon);
                }
            }
        }
    }

    fn create_icon(side: usize, mut bgra: Vec<u8>) -> HICON {
        let stride = side.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * side];
        for (index, pixel) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.swap(0, 2);
            if pixel[3] == 0 {
                let (x, y) = (index % side, index / side);
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        // CreateIcon copies the aligned 1-bit mask and the 32-bit BGRA pixels.
        unsafe {
            CreateIcon(
                null_mut(),
                side as i32,
                side as i32,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        }
    }
}
