//! GDI and USER shims drawing into RGBA canvases. Handles are
//! small integers indexing module state; the gauge canvas DC is
//! what GetDC returns while a gauge callback runs.

use super::{shim_string, shim_wide_string, with_state};
use image::{Rgba, RgbaImage};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Canvas = Arc<Mutex<RgbaImage>>;

pub struct Dc {
    image: Canvas,
    brush: [u8; 4],
    pen: [u8; 4],
    pen_width: i32,
    text_color: [u8; 4],
    bk_color: [u8; 4],
    bk_transparent: bool,
    font_height: i32,
    pos: (i32, i32),
    selected_bitmap: Option<usize>,
}

enum Object {
    Dc(Box<Dc>),
    Bitmap(Canvas),
    Brush([u8; 4]),
    Pen([u8; 4], i32),
    Font(i32),
}

#[derive(Default)]
pub struct GdiState {
    objects: HashMap<usize, Object>,
    next_handle: usize,
    font: Option<ab_glyph::FontArc>,
    font_tried: bool,
}

impl GdiState {
    fn alloc(&mut self, object: Object) -> usize {
        self.next_handle += 0x10;
        let handle = 0x1_0000 + self.next_handle;
        self.objects.insert(handle, object);
        handle
    }

    fn dc(&mut self, handle: usize) -> Option<&mut Dc> {
        match self.objects.get_mut(&handle) {
            Some(Object::Dc(dc)) => Some(dc),
            _ => None,
        }
    }

    fn font(&mut self) -> Option<ab_glyph::FontArc> {
        if !self.font_tried {
            self.font_tried = true;
            let mut database = fontdb::Database::new();
            database.load_system_fonts();
            let query = fontdb::Query {
                families: &[fontdb::Family::SansSerif],
                ..fontdb::Query::default()
            };
            if let Some(id) = database.query(&query) {
                self.font = database
                    .with_face_data(id, |data, index| {
                        ab_glyph::FontVec::try_from_vec_and_index(data.to_vec(), index)
                            .ok()
                            .map(ab_glyph::FontArc::from)
                    })
                    .flatten();
            }
        }
        self.font.clone()
    }
}

fn colorref(value: u32) -> [u8; 4] {
    // COLORREF is 0x00BBGGRR.
    [value as u8, (value >> 8) as u8, (value >> 16) as u8, 255]
}

fn put(image: &mut RgbaImage, x: i32, y: i32, color: [u8; 4]) {
    if x >= 0 && y >= 0 && (x as u32) < image.width() && (y as u32) < image.height() {
        image.put_pixel(x as u32, y as u32, Rgba(color));
    }
}

fn fill_rect(image: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    for row in y..y.saturating_add(h) {
        for col in x..x.saturating_add(w) {
            put(image, col, row, color);
        }
    }
}

fn line(image: &mut RgbaImage, from: (i32, i32), to: (i32, i32), color: [u8; 4], width: i32) {
    let steps = (to.0 - from.0).abs().max((to.1 - from.1).abs()).max(1);
    for step in 0..=steps {
        let x = from.0 + (to.0 - from.0) * step / steps;
        let y = from.1 + (to.1 - from.1) * step / steps;
        fill_rect(image, x, y, width.max(1), width.max(1), color);
    }
}

fn new_dc(image: Canvas) -> Dc {
    Dc {
        image,
        brush: [255, 255, 255, 255],
        pen: [0, 0, 0, 255],
        pen_width: 1,
        text_color: [0, 0, 0, 255],
        bk_color: [255, 255, 255, 255],
        bk_transparent: false,
        font_height: 16,
        pos: (0, 0),
        selected_bitmap: None,
    }
}

/// The DC a gauge draws into: its canvas while a callback runs,
/// a scratch image otherwise so stray drawing cannot crash.
pub fn canvas_dc(state: &mut super::ModuleState, canvas: Canvas) -> usize {
    state.gdi.alloc(Object::Dc(Box::new(new_dc(canvas))))
}

/// Draw text directly into a canvas for element strings.
pub fn draw_text(
    state: &mut super::ModuleState,
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    text: &str,
    color: [u8; 4],
    height: i32,
) {
    let height = height.abs().clamp(8, 128);
    if let Some(font) = state.gdi.font() {
        use ab_glyph::{Font, PxScale, ScaleFont};
        let scaled = font.as_scaled(PxScale::from(height as f32));
        let mut pen_x = x as f32;
        let baseline = y as f32 + scaled.ascent();
        for ch in text.chars() {
            let glyph = scaled.scaled_glyph(ch);
            let advance = scaled.h_advance(glyph.id);
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, coverage| {
                    if coverage > 0.05 {
                        put(
                            canvas,
                            pen_x as i32 + bounds.min.x as i32 + gx as i32,
                            baseline as i32 + bounds.min.y as i32 + gy as i32,
                            color,
                        );
                    }
                });
            }
            pen_x += advance;
        }
    } else {
        let cell = (height / 2).max(4);
        for (index, _) in text.chars().enumerate() {
            fill_rect(canvas, x + index as i32 * cell, y, cell - 1, height, color);
        }
    }
}

fn gauge_dc() -> usize {
    with_state(|state| {
        let canvas = state
            .current_canvas
            .clone()
            .unwrap_or_else(|| Arc::new(Mutex::new(RgbaImage::new(256, 256))));
        state.gdi.alloc(Object::Dc(Box::new(new_dc(canvas))))
    })
    .unwrap_or(0)
}

pub fn lookup(dll: &str, name: &str) -> Option<usize> {
    let address = match (dll, name) {
        ("gdi32", "CreateCompatibleDC") => create_compatible_dc as *const () as usize,
        ("gdi32", "CreateCompatibleBitmap") => create_compatible_bitmap as *const () as usize,
        ("gdi32", "CreateDIBSection") => create_dib_section as *const () as usize,
        ("gdi32", "SelectObject") => select_object as *const () as usize,
        ("gdi32", "DeleteObject") => delete_object as *const () as usize,
        ("gdi32", "DeleteDC") => delete_object as *const () as usize,
        ("gdi32", "BitBlt") => bit_blt as *const () as usize,
        ("gdi32", "StretchBlt") => stretch_blt as *const () as usize,
        ("gdi32", "PatBlt") => pat_blt as *const () as usize,
        ("gdi32", "SetPixel") => set_pixel as *const () as usize,
        ("gdi32", "GetPixel") => get_pixel as *const () as usize,
        ("gdi32", "MoveToEx") => move_to_ex as *const () as usize,
        ("gdi32", "LineTo") => line_to as *const () as usize,
        ("gdi32", "Rectangle") => rectangle as *const () as usize,
        ("gdi32", "Ellipse") => ellipse as *const () as usize,
        ("gdi32", "CreateSolidBrush") => create_solid_brush as *const () as usize,
        ("gdi32", "CreatePen") => create_pen as *const () as usize,
        ("gdi32", "GetStockObject") => get_stock_object as *const () as usize,
        ("gdi32", "SetBkColor") => set_bk_color as *const () as usize,
        ("gdi32", "SetTextColor") => set_text_color as *const () as usize,
        ("gdi32", "SetBkMode") => set_bk_mode as *const () as usize,
        ("gdi32", "TextOutA") => text_out_a as *const () as usize,
        ("gdi32", "TextOutW") => text_out_w as *const () as usize,
        ("gdi32", "GetTextExtentPoint32A") => text_extent_a as *const () as usize,
        ("gdi32", "GetTextExtentPoint32W") => text_extent_w as *const () as usize,
        ("gdi32", "CreateFontA") => create_font_a as *const () as usize,
        ("gdi32", "CreateFontW") => create_font_a as *const () as usize,
        ("gdi32", "CreateFontIndirectA") => create_font_indirect as *const () as usize,
        ("gdi32", "CreateFontIndirectW") => create_font_indirect as *const () as usize,
        ("gdi32", "SetDIBitsToDevice") => set_dibits_to_device as *const () as usize,
        ("gdi32", "StretchDIBits") => stretch_dibits as *const () as usize,
        ("gdi32", "GetObjectA") => get_object_a as *const () as usize,
        ("gdi32", "GetDeviceCaps") => get_device_caps as *const () as usize,
        ("user32", "GetDC") => get_dc as *const () as usize,
        ("user32", "ReleaseDC") => release_dc as *const () as usize,
        ("user32", "LoadBitmapA") => load_bitmap_a as *const () as usize,
        ("user32", "LoadBitmapW") => load_bitmap_w as *const () as usize,
        ("user32", "LoadImageA") => load_image_a as *const () as usize,
        ("user32", "LoadImageW") => load_image_w as *const () as usize,
        ("user32", "MessageBoxA") => message_box_a as *const () as usize,
        ("user32", "MessageBoxW") => message_box_w as *const () as usize,
        ("user32", "GetSystemMetrics") => get_system_metrics as *const () as usize,
        ("user32", "FindWindowA") => find_window as *const () as usize,
        ("user32", "FindWindowW") => find_window as *const () as usize,
        ("user32", "SetTimer") => set_timer as *const () as usize,
        ("user32", "KillTimer") => kill_timer as *const () as usize,
        ("user32", "PostMessageA") => post_message as *const () as usize,
        ("user32", "PostMessageW") => post_message as *const () as usize,
        ("user32", "SendMessageA") => post_message as *const () as usize,
        ("user32", "SendMessageW") => post_message as *const () as usize,
        ("user32", "GetWindowThreadProcessId") => get_window_thread as *const () as usize,
        _ => return None,
    };
    Some(address)
}

extern "win64" fn get_dc(_window: usize) -> usize {
    gauge_dc()
}

extern "win64" fn release_dc(_window: usize, dc: usize) -> i32 {
    with_state(|state| state.gdi.objects.remove(&dc));
    1
}

extern "win64" fn create_compatible_dc(_dc: usize) -> usize {
    with_state(|state| {
        let image = Arc::new(Mutex::new(RgbaImage::new(1, 1)));
        state.gdi.alloc(Object::Dc(Box::new(new_dc(image))))
    })
    .unwrap_or(0)
}

extern "win64" fn create_compatible_bitmap(_dc: usize, width: i32, height: i32) -> usize {
    with_state(|state| {
        let image = RgbaImage::new(width.clamp(1, 8192) as u32, height.clamp(1, 8192) as u32);
        state.gdi.alloc(Object::Bitmap(Arc::new(Mutex::new(image))))
    })
    .unwrap_or(0)
}

extern "win64" fn create_dib_section(
    _dc: usize,
    info: *const u8,
    _usage: u32,
    bits: *mut *mut u8,
    _section: usize,
    _offset: u32,
) -> usize {
    // BITMAPINFOHEADER: size, width, height, planes, bitcount.
    let (width, height) = if info.is_null() {
        (1, 1)
    } else {
        unsafe {
            (
                std::ptr::read_unaligned(info.add(4) as *const i32),
                std::ptr::read_unaligned(info.add(8) as *const i32),
            )
        }
    };
    let handle = create_compatible_bitmap(0, width, height.abs());
    if !bits.is_null() {
        // The gauge writes pixels directly; point it at the
        // canvas buffer. BGRA order matches our RGBA only after
        // the gauge writes, so channels swap on blit reads. This
        // is approximate and noted in the loader log.
        with_state(|state| {
            if let Some(Object::Bitmap(image)) = state.gdi.objects.get(&handle) {
                let mut image = image.lock().unwrap();
                unsafe { *bits = image.as_mut_ptr() };
            }
            if state.missing_called.insert("CreateDIBSection".into()) {
                state.note("CreateDIBSection pixels are RGBA, gauge may write BGRA".into());
            }
        });
    }
    handle
}

extern "win64" fn select_object(dc: usize, object: usize) -> usize {
    with_state(|state| {
        let selected = match state.gdi.objects.get(&object) {
            Some(Object::Bitmap(image)) => Some(image.clone()),
            Some(Object::Brush(color)) => {
                let color = *color;
                if let Some(dc) = state.gdi.dc(dc) {
                    dc.brush = color;
                }
                return object;
            }
            Some(Object::Pen(color, width)) => {
                let (color, width) = (*color, *width);
                if let Some(dc) = state.gdi.dc(dc) {
                    dc.pen = color;
                    dc.pen_width = width;
                }
                return object;
            }
            Some(Object::Font(height)) => {
                let height = *height;
                if let Some(dc) = state.gdi.dc(dc) {
                    dc.font_height = height;
                }
                return object;
            }
            _ => None,
        };
        match (selected, state.gdi.dc(dc)) {
            (Some(image), Some(dc)) => {
                let previous = dc.selected_bitmap.unwrap_or(0);
                dc.image = image;
                dc.selected_bitmap = Some(object);
                previous
            }
            _ => 0,
        }
    })
    .unwrap_or(0)
}

extern "win64" fn delete_object(handle: usize) -> i32 {
    with_state(|state| state.gdi.objects.remove(&handle).is_some() as i32).unwrap_or(0)
}

#[allow(clippy::too_many_arguments)] // mirrors the GDI blit calls
fn blit(
    dest: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: usize,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> i32 {
    with_state(|state| {
        let Some(source) = state.gdi.dc(src).map(|dc| dc.image.lock().unwrap().clone()) else {
            return 0;
        };
        let Some(dc) = state.gdi.dc(dest) else {
            return 0;
        };
        let brush = dc.brush;
        let mut image = dc.image.lock().unwrap();
        for row in 0..h {
            for col in 0..w {
                let source_x = sx + col * sw.max(1) / w.max(1);
                let source_y = sy + row * sh.max(1) / h.max(1);
                let pixel = if source_x >= 0
                    && source_y >= 0
                    && (source_x as u32) < source.width()
                    && (source_y as u32) < source.height()
                {
                    source.get_pixel(source_x as u32, source_y as u32).0
                } else {
                    [0, 0, 0, 255]
                };
                // SRCCOPY is the common case; PATCOPY fills with
                // the brush, other rops fall back to copy.
                let color = if rop == 0x00F0_0021 { brush } else { pixel };
                put(&mut image, x + col, y + row, color);
            }
        }
        1
    })
    .unwrap_or(0)
}

extern "win64" fn bit_blt(
    dest: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: usize,
    sx: i32,
    sy: i32,
    rop: u32,
) -> i32 {
    blit(dest, x, y, w, h, src, sx, sy, w, h, rop)
}

extern "win64" fn stretch_blt(
    dest: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: usize,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> i32 {
    blit(dest, x, y, w, h, src, sx, sy, sw, sh, rop)
}

extern "win64" fn pat_blt(dc: usize, x: i32, y: i32, w: i32, h: i32, _rop: u32) -> i32 {
    with_state(|state| {
        let Some(dc) = state.gdi.dc(dc) else {
            return 0;
        };
        let brush = dc.brush;
        fill_rect(&mut dc.image.lock().unwrap(), x, y, w, h, brush);
        1
    })
    .unwrap_or(0)
}

extern "win64" fn set_pixel(dc: usize, x: i32, y: i32, color: u32) -> u32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            put(&mut dc.image.lock().unwrap(), x, y, colorref(color));
        }
    });
    color
}

extern "win64" fn get_pixel(dc: usize, x: i32, y: i32) -> u32 {
    with_state(|state| {
        let dc = state.gdi.dc(dc)?;
        let image = dc.image.lock().unwrap();
        if x < 0 || y < 0 || x as u32 >= image.width() || y as u32 >= image.height() {
            return Some(0xffff_ffff);
        }
        let [r, g, b, _] = image.get_pixel(x as u32, y as u32).0;
        Some(u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
    })
    .flatten()
    .unwrap_or(0xffff_ffff)
}

extern "win64" fn move_to_ex(dc: usize, x: i32, y: i32, _point: usize) -> i32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            dc.pos = (x, y);
        }
    });
    1
}

extern "win64" fn line_to(dc: usize, x: i32, y: i32) -> i32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            let (from, color, width) = (dc.pos, dc.pen, dc.pen_width);
            line(&mut dc.image.lock().unwrap(), from, (x, y), color, width);
            dc.pos = (x, y);
        }
    });
    1
}

extern "win64" fn rectangle(dc: usize, left: i32, top: i32, right: i32, bottom: i32) -> i32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            let (brush, pen, width) = (dc.brush, dc.pen, dc.pen_width);
            let mut image = dc.image.lock().unwrap();
            fill_rect(&mut image, left, top, right - left, bottom - top, brush);
            line(&mut image, (left, top), (right - 1, top), pen, width);
            line(
                &mut image,
                (right - 1, top),
                (right - 1, bottom - 1),
                pen,
                width,
            );
            line(
                &mut image,
                (right - 1, bottom - 1),
                (left, bottom - 1),
                pen,
                width,
            );
            line(&mut image, (left, bottom - 1), (left, top), pen, width);
        }
    });
    1
}

extern "win64" fn ellipse(dc: usize, left: i32, top: i32, right: i32, bottom: i32) -> i32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            let brush = dc.brush;
            let mut image = dc.image.lock().unwrap();
            let (cx, cy) = ((left + right) as f64 / 2.0, (top + bottom) as f64 / 2.0);
            let (rx, ry) = ((right - left) as f64 / 2.0, (bottom - top) as f64 / 2.0);
            if rx > 0.0 && ry > 0.0 {
                for y in top..bottom {
                    for x in left..right {
                        let dx = (x as f64 - cx) / rx;
                        let dy = (y as f64 - cy) / ry;
                        if dx * dx + dy * dy <= 1.0 {
                            put(&mut image, x, y, brush);
                        }
                    }
                }
            }
        }
    });
    1
}

extern "win64" fn create_solid_brush(color: u32) -> usize {
    with_state(|state| state.gdi.alloc(Object::Brush(colorref(color)))).unwrap_or(0)
}

extern "win64" fn create_pen(_style: i32, width: i32, color: u32) -> usize {
    with_state(|state| state.gdi.alloc(Object::Pen(colorref(color), width.max(1)))).unwrap_or(0)
}

extern "win64" fn get_stock_object(index: i32) -> usize {
    // WHITE_BRUSH 0, LTGRAY 1, GRAY 2, DKGRAY 3, BLACK_BRUSH 4,
    // NULL_BRUSH 5, WHITE_PEN 6, BLACK_PEN 7, NULL_PEN 8.
    let color = match index {
        0 | 6 => [255, 255, 255, 255],
        1 => [192, 192, 192, 255],
        2 => [128, 128, 128, 255],
        3 => [64, 64, 64, 255],
        _ => [0, 0, 0, 255],
    };
    with_state(|state| {
        if index >= 6 {
            state.gdi.alloc(Object::Pen(color, 1))
        } else {
            state.gdi.alloc(Object::Brush(color))
        }
    })
    .unwrap_or(0)
}

extern "win64" fn set_bk_color(dc: usize, color: u32) -> u32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            dc.bk_color = colorref(color);
        }
    });
    color
}

extern "win64" fn set_text_color(dc: usize, color: u32) -> u32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            dc.text_color = colorref(color);
        }
    });
    color
}

extern "win64" fn set_bk_mode(dc: usize, mode: i32) -> i32 {
    with_state(|state| {
        if let Some(dc) = state.gdi.dc(dc) {
            dc.bk_transparent = mode == 1;
        }
    });
    mode
}

fn draw_text_dc(dc: usize, x: i32, y: i32, text: &str) -> i32 {
    with_state(|state| {
        let font = state.gdi.font();
        let Some(dc) = state.gdi.dc(dc) else {
            return 0;
        };
        let (color, bk, transparent, height) = (
            dc.text_color,
            dc.bk_color,
            dc.bk_transparent,
            dc.font_height.abs().max(8),
        );
        let mut image = dc.image.lock().unwrap();
        if let Some(font) = font {
            use ab_glyph::{Font, PxScale, ScaleFont};
            let scale = PxScale::from(height as f32);
            let scaled = font.as_scaled(scale);
            let mut pen_x = x as f32;
            let baseline = y as f32 + scaled.ascent();
            for ch in text.chars() {
                let glyph = scaled.scaled_glyph(ch);
                let advance = scaled.h_advance(glyph.id);
                if let Some(outlined) = font.outline_glyph(glyph) {
                    let bounds = outlined.px_bounds();
                    outlined.draw(|gx, gy, coverage| {
                        let px = pen_x as i32 + bounds.min.x as i32 + gx as i32;
                        let py = baseline as i32 + bounds.min.y as i32 + gy as i32;
                        if coverage > 0.05 {
                            let base = if transparent { color } else { bk };
                            let mix = |a: u8, b: u8| {
                                (f32::from(a) * coverage + f32::from(b) * (1.0 - coverage)) as u8
                            };
                            put(
                                &mut image,
                                px,
                                py,
                                [
                                    mix(color[0], base[0]),
                                    mix(color[1], base[1]),
                                    mix(color[2], base[2]),
                                    255,
                                ],
                            );
                        }
                    });
                }
                pen_x += advance;
            }
        } else {
            // No system font: block glyphs still mark the text.
            let cell = (height / 2).max(4);
            for (index, _) in text.chars().enumerate() {
                fill_rect(
                    &mut image,
                    x + index as i32 * cell,
                    y,
                    cell - 1,
                    height,
                    color,
                );
            }
        }
        1
    })
    .unwrap_or(0)
}

extern "win64" fn text_out_a(dc: usize, x: i32, y: i32, text: *const u8, count: i32) -> i32 {
    let Some(mut text) = (unsafe { shim_string(text) }) else {
        return 0;
    };
    if count >= 0 {
        text.truncate(count as usize);
    }
    draw_text_dc(dc, x, y, &text)
}

extern "win64" fn text_out_w(dc: usize, x: i32, y: i32, text: *const u16, count: i32) -> i32 {
    let Some(mut text) = (unsafe { shim_wide_string(text) }) else {
        return 0;
    };
    if count >= 0 {
        text = text.chars().take(count as usize).collect();
    }
    draw_text_dc(dc, x, y, &text)
}

fn text_extent(text: &str, size: *mut i32) -> i32 {
    if size.is_null() {
        return 0;
    }
    unsafe {
        *size = text.chars().count() as i32 * 8;
        *size.add(1) = 16;
    }
    1
}

extern "win64" fn text_extent_a(_dc: usize, text: *const u8, count: i32, size: *mut i32) -> i32 {
    let mut text = unsafe { shim_string(text) }.unwrap_or_default();
    if count >= 0 {
        text.truncate(count as usize);
    }
    text_extent(&text, size)
}

extern "win64" fn text_extent_w(_dc: usize, text: *const u16, count: i32, size: *mut i32) -> i32 {
    let mut text = unsafe { shim_wide_string(text) }.unwrap_or_default();
    if count >= 0 {
        text = text.chars().take(count as usize).collect();
    }
    text_extent(&text, size)
}

extern "win64" fn create_font_a(height: i32, _rest: usize) -> usize {
    with_state(|state| state.gdi.alloc(Object::Font(height.abs().max(8)))).unwrap_or(0)
}

extern "win64" fn create_font_indirect(logfont: *const u8) -> usize {
    // LOGFONT lfHeight is the first field.
    let height = if logfont.is_null() {
        16
    } else {
        unsafe { std::ptr::read_unaligned(logfont as *const i32) }
    };
    with_state(|state| state.gdi.alloc(Object::Font(height.abs().max(8)))).unwrap_or(0)
}

fn dib_pixels(info: *const u8, bits: *const u8) -> Option<RgbaImage> {
    if info.is_null() || bits.is_null() {
        return None;
    }
    unsafe {
        let header_size = std::ptr::read_unaligned(info as *const u32);
        if header_size < 40 {
            return None;
        }
        let width = std::ptr::read_unaligned(info.add(4) as *const i32);
        let height = std::ptr::read_unaligned(info.add(8) as *const i32);
        let bit_count = std::ptr::read_unaligned(info.add(14) as *const u16);
        if !(1..=8192).contains(&width) || height == 0 || height.abs() > 8192 {
            return None;
        }
        let rows = height.unsigned_abs();
        let mut image = RgbaImage::new(width as u32, rows);
        let bytes_per_pixel = match bit_count {
            32 => 4,
            24 => 3,
            _ => return None,
        };
        let stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
        for row in 0..rows {
            let source_row = if height > 0 { rows - 1 - row } else { row };
            for col in 0..width as u32 {
                let at = bits.add(source_row as usize * stride + col as usize * bytes_per_pixel);
                let (b, g, r) = (*at, *at.add(1), *at.add(2));
                let a = if bytes_per_pixel == 4 {
                    *at.add(3)
                } else {
                    255
                };
                image.put_pixel(col, row, Rgba([r, g, b, a]));
            }
        }
        Some(image)
    }
}

extern "win64" fn set_dibits_to_device(
    dc: usize,
    x: i32,
    y: i32,
    _w: u32,
    _h: u32,
    _sx: i32,
    _sy: i32,
    _start: u32,
    _lines: u32,
    bits: *const u8,
    info: *const u8,
    _usage: u32,
) -> i32 {
    let Some(source) = dib_pixels(info, bits) else {
        return 0;
    };
    with_state(|state| {
        let Some(dc) = state.gdi.dc(dc) else {
            return 0;
        };
        let mut image = dc.image.lock().unwrap();
        for (col, row, pixel) in source.enumerate_pixels() {
            put(&mut image, x + col as i32, y + row as i32, pixel.0);
        }
        source.height() as i32
    })
    .unwrap_or(0)
}

extern "win64" fn stretch_dibits(
    dc: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    _sx: i32,
    _sy: i32,
    _sw: i32,
    _sh: i32,
    bits: *const u8,
    info: *const u8,
    _usage: u32,
    _rop: u32,
) -> i32 {
    let Some(source) = dib_pixels(info, bits) else {
        return 0;
    };
    with_state(|state| {
        let Some(dc) = state.gdi.dc(dc) else {
            return 0;
        };
        let mut image = dc.image.lock().unwrap();
        for row in 0..h {
            for col in 0..w {
                let sx =
                    (col * source.width() as i32 / w.max(1)).clamp(0, source.width() as i32 - 1);
                let sy =
                    (row * source.height() as i32 / h.max(1)).clamp(0, source.height() as i32 - 1);
                let pixel = source.get_pixel(sx as u32, sy as u32).0;
                put(&mut image, x + col, y + row, pixel);
            }
        }
        h
    })
    .unwrap_or(0)
}

extern "win64" fn get_object_a(handle: usize, size: i32, buffer: *mut u8) -> i32 {
    // BITMAP: type, width, height, width_bytes, planes, bits_pixel, bits.
    with_state(|state| {
        let Some(Object::Bitmap(image)) = state.gdi.objects.get(&handle) else {
            return 0;
        };
        if buffer.is_null() || size < 32 {
            return 32;
        }
        let image = image.lock().unwrap();
        unsafe {
            let write = |offset: usize, value: i32| {
                std::ptr::write_unaligned(buffer.add(offset) as *mut i32, value)
            };
            write(0, 0);
            write(4, image.width() as i32);
            write(8, image.height() as i32);
            write(12, image.width() as i32 * 4);
            std::ptr::write_unaligned(buffer.add(16) as *mut u16, 1);
            std::ptr::write_unaligned(buffer.add(18) as *mut u16, 32);
            std::ptr::write_unaligned(buffer.add(24) as *mut usize, image.as_ptr() as usize);
        }
        32
    })
    .unwrap_or(0)
}

extern "win64" fn get_device_caps(_dc: usize, index: i32) -> i32 {
    match index {
        8 => 1920,  // HORZRES
        10 => 1080, // VERTRES
        12 => 32,   // BITSPIXEL
        88 | 90 => 96,
        _ => 0,
    }
}

fn load_bitmap(id: Option<u32>, name: Option<String>) -> usize {
    with_state(|state| {
        let found = state
            .bitmaps
            .iter()
            .find(|(bitmap_id, bitmap_name, _)| {
                (id.is_some() && *bitmap_id == id)
                    || (name.is_some()
                        && bitmap_name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(name.as_deref().unwrap())))
            })
            .map(|(_, _, data)| data.clone());
        let Some(data) = found else {
            return 0;
        };
        let Ok(dib) = esp_formats::texture::bmp::Dib::parse(&data) else {
            return 0;
        };
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        let Ok(decoded) = dib.decode(limits) else {
            return 0;
        };
        state
            .gdi
            .alloc(Object::Bitmap(Arc::new(Mutex::new(decoded.into_rgba8()))))
    })
    .unwrap_or(0)
}

extern "win64" fn load_bitmap_a(_instance: usize, name: *const u8) -> usize {
    if (name as usize) < 0x1_0000 {
        load_bitmap(Some(name as u32), None)
    } else {
        load_bitmap(None, unsafe { shim_string(name) })
    }
}

extern "win64" fn load_bitmap_w(_instance: usize, name: *const u16) -> usize {
    if (name as usize) < 0x1_0000 {
        load_bitmap(Some(name as u32), None)
    } else {
        load_bitmap(None, unsafe { shim_wide_string(name) })
    }
}

extern "win64" fn load_image_a(
    instance: usize,
    name: *const u8,
    _kind: u32,
    _w: i32,
    _h: i32,
    _flags: u32,
) -> usize {
    load_bitmap_a(instance, name)
}

extern "win64" fn load_image_w(
    instance: usize,
    name: *const u16,
    _kind: u32,
    _w: i32,
    _h: i32,
    _flags: u32,
) -> usize {
    load_bitmap_w(instance, name)
}

extern "win64" fn message_box_a(
    _window: usize,
    text: *const u8,
    caption: *const u8,
    _kind: u32,
) -> i32 {
    let text = unsafe { shim_string(text) }.unwrap_or_default();
    let caption = unsafe { shim_string(caption) }.unwrap_or_default();
    with_state(|state| state.note(format!("MessageBox {caption}: {text}")));
    1 // IDOK
}

extern "win64" fn message_box_w(
    _window: usize,
    text: *const u16,
    caption: *const u16,
    _kind: u32,
) -> i32 {
    let text = unsafe { shim_wide_string(text) }.unwrap_or_default();
    let caption = unsafe { shim_wide_string(caption) }.unwrap_or_default();
    with_state(|state| state.note(format!("MessageBox {caption}: {text}")));
    1
}

extern "win64" fn get_system_metrics(index: i32) -> i32 {
    match index {
        0 => 1920,
        1 => 1080,
        _ => 0,
    }
}

extern "win64" fn find_window(_class: usize, _title: usize) -> usize {
    // A fake main window handle; timers and messages against it
    // are accepted and dropped.
    0x1_0000
}

extern "win64" fn set_timer(_window: usize, id: usize, _ms: u32, _proc: usize) -> usize {
    with_state(|state| {
        if state.missing_called.insert("SetTimer".into()) {
            state.note("SetTimer callbacks are not driven yet".into());
        }
    });
    if id == 0 { 1 } else { id }
}

extern "win64" fn kill_timer(_window: usize, _id: usize) -> i32 {
    1
}

extern "win64" fn post_message(_window: usize, _message: u32, _w: usize, _l: usize) -> i32 {
    1
}

extern "win64" fn get_window_thread(_window: usize, process: *mut u32) -> u32 {
    if !process.is_null() {
        unsafe { *process = std::process::id() };
    }
    1
}
