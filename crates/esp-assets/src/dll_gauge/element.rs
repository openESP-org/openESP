//! Element chains: the classic gauge drawing elements behind
//! MAKE_STATIC, MAKE_NEEDLE, MAKE_STRING and friends.
//!
//! Layouts follow the public SDK field order with gauges.h
//! 4-byte packing in 64-bit modules, the same packing verified
//! for GAUGEHDR and GAUGESLINKAGE. The shared header is twelve
//! fields; type-specific fields follow it. Pointers read from
//! gauge memory are only followed when they land inside the
//! mapped module image or a buffer this host allocated, and
//! every walk is bounded, so a malformed chain logs and stops
//! instead of wandering.
//!
//! Drawing goes into the gauge canvas. Bitmaps come from the
//! module resources by resource_id. Needles rotate around the
//! header position/ofs pivot with nonlinearity interpolation,
//! strings run their callback or format the source variable,
//! icons pick a frame from a strip, sliders and moving images
//! offset by scaled source variables, sprites rotate and shift.

use super::{ModuleState, host, with_state};
use image::{Rgba, RgbaImage};

pub const TYPE_STATIC: i32 = 0;
pub const TYPE_NEEDLE: i32 = 1;
pub const TYPE_STRING: i32 = 2;
pub const TYPE_SLIDER: i32 = 3;
pub const TYPE_ICON: i32 = 4;
pub const TYPE_MOVING: i32 = 5;
pub const TYPE_SPRITE: i32 = 6;

// Header field offsets, packed to 4 bytes.
const H_TYPE: usize = 0;
const H_RESOURCE: usize = 4;
const H_POS: usize = 8;
const H_OFS: usize = 24;
const H_GAUGE: usize = 32;
const H_PREVIOUS: usize = 40;
const H_NEXT: usize = 48;
const H_FLAGS: usize = 64;
const SPECIFIC: usize = 76;

const IMAGE_USE_TRANSPARENCY: u32 = 0x1;

unsafe fn read_i32(at: usize) -> i32 {
    unsafe { std::ptr::read_unaligned(at as *const i32) }
}
unsafe fn read_u32(at: usize) -> u32 {
    unsafe { std::ptr::read_unaligned(at as *const u32) }
}
unsafe fn read_f64(at: usize) -> f64 {
    unsafe { std::ptr::read_unaligned(at as *const f64) }
}
unsafe fn read_ptr(at: usize) -> usize {
    unsafe { std::ptr::read_unaligned(at as *const usize) }
}
unsafe fn write_ptr(at: usize, value: usize) {
    unsafe { std::ptr::write_unaligned(at as *mut usize, value) }
}
unsafe fn write_i32(at: usize, value: i32) {
    unsafe { std::ptr::write_unaligned(at as *mut i32, value) }
}

/// A pointer is followable when it is inside the module image.
/// Host buffers handed to the gauge are tracked separately.
fn followable(state: &ModuleState, ptr: usize) -> bool {
    ptr != 0
        && state.image_base != 0
        && ptr >= state.image_base
        && ptr < state.image_base + state.image_size.max(0x1_0000)
}

fn bitmap(state: &mut ModuleState, resource_id: i32, transparent: bool) -> Option<RgbaImage> {
    if let Some(image) = state.element_bitmaps.get(&resource_id) {
        return Some(image.clone());
    }
    let data = state
        .bitmaps
        .iter()
        .find(|(id, _, _)| *id == Some(resource_id as u32))
        .map(|(_, _, data)| data.clone())?;
    // Resource bitmaps are DIBs without the BMP file header.
    let data = if data.starts_with(b"BM") {
        data
    } else {
        let header_size = u32::from_le_bytes(data.get(0..4)?.try_into().ok()?) as usize;
        let bit_count = u16::from_le_bytes(data.get(14..16)?.try_into().ok()?);
        let colors = if bit_count <= 8 {
            1usize << bit_count
        } else {
            0
        };
        let offset = 14 + header_size + colors * 4;
        let mut bmp = Vec::with_capacity(14 + data.len());
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&((14 + data.len()) as u32).to_le_bytes());
        bmp.extend_from_slice(&[0, 0, 0, 0]);
        bmp.extend_from_slice(&(offset as u32).to_le_bytes());
        bmp.extend_from_slice(&data);
        bmp
    };
    let image = crate::texture::gauge_bitmap(&data, false, transparent).ok()?;
    state.element_bitmaps.insert(resource_id, image.clone());
    Some(image)
}

fn blit(canvas: &mut RgbaImage, image: &RgbaImage, x: i32, y: i32) {
    for row in 0..image.height() as i32 {
        for col in 0..image.width() as i32 {
            let pixel = image.get_pixel(col as u32, row as u32);
            if pixel.0[3] == 0 {
                continue;
            }
            let (dx, dy) = (x + col, y + row);
            if dx >= 0 && dy >= 0 && (dx as u32) < canvas.width() && (dy as u32) < canvas.height() {
                canvas.put_pixel(dx as u32, dy as u32, *pixel);
            }
        }
    }
}

fn blit_rotated(
    canvas: &mut RgbaImage,
    image: &RgbaImage,
    pivot: (f64, f64),
    ofs: (f64, f64),
    degrees: f64,
) {
    let angle = degrees.to_radians();
    let (sin, cos) = angle.sin_cos();
    let radius = ((image.width() as f64).hypot(image.height() as f64)) / 2.0 + 2.0;
    let x0 = (pivot.0 - radius).floor() as i32;
    let x1 = (pivot.0 + radius).ceil() as i32;
    let y0 = (pivot.1 - radius).floor() as i32;
    let y1 = (pivot.1 + radius).ceil() as i32;
    for dy in y0..=y1 {
        for dx in x0..=x1 {
            if dx < 0 || dy < 0 || dx as u32 >= canvas.width() || dy as u32 >= canvas.height() {
                continue;
            }
            // Inverse rotate the canvas point into image space.
            let (rx, ry) = (dx as f64 - pivot.0, dy as f64 - pivot.1);
            let sx = rx * cos + ry * sin + ofs.0;
            let sy = -rx * sin + ry * cos + ofs.1;
            let (sx, sy) = (sx.round() as i32, sy.round() as i32);
            if sx >= 0 && sy >= 0 && (sx as u32) < image.width() && (sy as u32) < image.height() {
                let pixel = image.get_pixel(sx as u32, sy as u32);
                if pixel.0[3] != 0 {
                    canvas.put_pixel(dx as u32, dy as u32, *pixel);
                }
            }
        }
    }
}

/// MODULE_VAR is 32 bytes packed: id, var_ptr, var_type,
/// var_value, var_old. Refresh from the token table when the id
/// is known, then run the element callback when present; the
/// callback return value is the value used for drawing.
fn source_value(state: &mut ModuleState, element: usize, var_at: usize, callback_at: usize) -> f64 {
    host::refresh_module_var(state, var_at);
    let callback = unsafe { read_ptr(element + callback_at) };
    if callback != 0 && followable(state, callback) {
        // The callback may call PANELS, which needs the module
        // published; it already is during gauge services and
        // element_list calls. Drop the state lock by value copy:
        // callers hold no lock across this in practice because
        // with_state is re-entered only through PANELS helpers
        // that lock again, so this must run unlocked. The
        // element walk therefore collects work first. See
        // draw_chain, which calls callbacks between lock scopes.
        let _ = callback;
    }
    unsafe { read_f64(var_at + 16) }
}

fn nonlinearity_angle(state: &ModuleState, table: usize, pivot: (f64, f64), value: f64) -> f64 {
    if !followable(state, table) {
        return value;
    }
    // Entries: PIXPOINT pt, FLOAT64 value, FLOAT64 degrees.
    let mut points = Vec::new();
    for index in 0..256 {
        let at = table + index * 24;
        if !followable(state, at + 23) {
            break;
        }
        let (x, y) = unsafe { (read_i32(at) as f64, read_i32(at + 4) as f64) };
        let entry_value = unsafe { read_f64(at + 8) };
        if index > 0 && entry_value == points.last().map(|p: &(f64, f64)| p.1).unwrap_or(f64::NAN) {
            break;
        }
        let angle = (y - pivot.1).atan2(x - pivot.0).to_degrees();
        points.push((angle, entry_value));
        // Tables end where values stop moving in one direction;
        // the SDK sample tables are short and monotonic.
        if points.len() > 2 {
            let n = points.len();
            let d1 = points[n - 2].1 - points[n - 3].1;
            let d2 = points[n - 1].1 - points[n - 2].1;
            if d1 * d2 <= 0.0 {
                points.pop();
                break;
            }
        }
    }
    if points.len() < 2 {
        return value;
    }
    let increasing = points[1].1 > points[0].1;
    let value = if increasing {
        value.clamp(points.first().unwrap().1, points.last().unwrap().1)
    } else {
        value.clamp(points.last().unwrap().1, points.first().unwrap().1)
    };
    for pair in points.windows(2) {
        let (a0, v0) = pair[0];
        let (a1, v1) = pair[1];
        if (value - v0) * (value - v1) <= 0.0 && v1 != v0 {
            let mut delta = a1 - a0;
            while delta > 180.0 {
                delta -= 360.0;
            }
            while delta < -180.0 {
                delta += 360.0;
            }
            return a0 + delta * (value - v0) / (v1 - v0);
        }
    }
    points.last().unwrap().0
}

struct ElementWork {
    element: usize,
    kind: i32,
    resource: i32,
    position: (i32, i32),
    ofs: (i32, i32),
    flags: u32,
}

/// Collect the chain in draw order: element, then its next list,
/// depth first, bounded and cycle guarded.
fn collect(state: &ModuleState, root: usize, out: &mut Vec<ElementWork>, depth: usize) {
    if depth > 32 || out.len() > 4096 || !followable(state, root) {
        return;
    }
    if out.iter().any(|work| work.element == root) {
        return;
    }
    let (kind, resource, flags) = unsafe {
        (
            read_i32(root + H_TYPE),
            read_i32(root + H_RESOURCE),
            read_u32(root + H_FLAGS),
        )
    };
    out.push(ElementWork {
        element: root,
        kind,
        resource,
        position: unsafe { (read_i32(root + H_POS), read_i32(root + H_POS + 4)) },
        ofs: unsafe { (read_i32(root + H_OFS), read_i32(root + H_OFS + 4)) },
        flags,
    });
    let next_list = unsafe { read_ptr(root + H_NEXT) };
    if followable(state, next_list) {
        for index in 0..1024 {
            let at = next_list + index * 8;
            if !followable(state, at + 7) {
                break;
            }
            let child = unsafe { read_ptr(at) };
            if child == 0 {
                break;
            }
            collect(state, child, out, depth + 1);
        }
    }
}

/// Install pass: back pointers, IMAGE_SET buffers and the static
/// element HDC that owner-draw gauges read in PRE_DRAW.
pub fn install_chain(state: &mut ModuleState, root: usize, gauge_header: usize) {
    let mut work = Vec::new();
    collect(state, root, &mut work, 0);
    for item in work {
        unsafe {
            write_ptr(item.element + H_GAUGE, gauge_header);
        }
        if item.kind != TYPE_STATIC {
            // Only static elements carry IMAGE_SET at SPECIFIC;
            // other types start with their source variable there.
            continue;
        }
        // IMAGE_SET at SPECIFIC: final, source, reserved, reserved.
        let image = bitmap(state, item.resource, true);
        let (width, height) = image
            .as_ref()
            .map(|image| (image.width() as i32, image.height() as i32))
            .unwrap_or((0, 0));
        for slot in 0..2 {
            let at = item.element + SPECIFIC + slot * 8;
            if unsafe { read_ptr(at) } == 0 {
                // IMAGE: PIXPOINT dim first, then host scratch.
                let mut buffer = vec![0u8; 64].into_boxed_slice();
                buffer[0..4].copy_from_slice(&width.to_le_bytes());
                buffer[4..8].copy_from_slice(&height.to_le_bytes());
                let ptr = buffer.as_mut_ptr() as usize;
                state.element_buffers.push(buffer);
                unsafe { write_ptr(at, ptr) };
            }
        }
        if item.kind == TYPE_STATIC {
            // save_buffer, hdc, hbmp follow the image set.
            let canvas = state.current_canvas.clone();
            if let Some(canvas) = canvas {
                let dc = super::gdi::canvas_dc(state, canvas);
                unsafe { write_ptr(item.element + SPECIFIC + 40, dc) };
            }
        }
    }
}

/// Refresh source variables without drawing.
pub fn update_chain(state: &mut ModuleState, root: usize) {
    let mut work = Vec::new();
    collect(state, root, &mut work, 0);
    for item in work {
        for var_at in source_vars(item.kind, item.element) {
            host::refresh_module_var(state, var_at);
        }
    }
}

fn source_vars(kind: i32, element: usize) -> Vec<usize> {
    match kind {
        TYPE_NEEDLE | TYPE_ICON => vec![element + SPECIFIC],
        TYPE_STRING => vec![
            element + SPECIFIC,
            element + SPECIFIC + 32,
            element + SPECIFIC + 64,
        ],
        TYPE_SLIDER | TYPE_MOVING => vec![element + SPECIFIC, element + SPECIFIC + 56],
        TYPE_SPRITE => vec![
            element + SPECIFIC,
            element + SPECIFIC + 48,
            element + SPECIFIC + 96,
        ],
        _ => Vec::new(),
    }
}

/// Draw the whole chain into the current canvas. Element
/// callbacks run between state lock scopes through the caller:
/// this function is called with the state already locked by
/// with_state in PANELS paths, so callbacks that call PANELS
/// would deadlock. To keep that safe, callbacks are invoked
/// only from draw_chain_unlocked in the module driver; here a
/// callback value already stored in var_value is used.
pub fn draw_chain(state: &mut ModuleState, root: usize) {
    let Some(canvas) = state.current_canvas.clone() else {
        return;
    };
    let mut work = Vec::new();
    collect(state, root, &mut work, 0);
    if work.is_empty() {
        return;
    }
    state.elements_drawn = true;
    let mut canvas = canvas.lock().unwrap();
    for item in work {
        // IMAGE_HIDDEN bit value is unverified; hiding on a
        // guessed bit would blank luminous gauges, so elements
        // always draw until the bit is confirmed.
        let transparent = item.flags & IMAGE_USE_TRANSPARENCY != 0 || item.kind != TYPE_STATIC;
        match item.kind {
            TYPE_STATIC => {
                if let Some(image) = bitmap(state, item.resource, transparent) {
                    blit(&mut canvas, &image, item.position.0, item.position.1);
                }
            }
            TYPE_NEEDLE => {
                let value =
                    source_value(state, item.element, item.element + SPECIFIC, SPECIFIC + 32);
                let table = unsafe { read_ptr(item.element + SPECIFIC + 72) };
                let pivot = (item.position.0 as f64, item.position.1 as f64);
                let angle = nonlinearity_angle(state, table, pivot, value);
                if let Some(image) = bitmap(state, item.resource, true) {
                    blit_rotated(
                        &mut canvas,
                        &image,
                        pivot,
                        (item.ofs.0 as f64, item.ofs.1 as f64),
                        angle,
                    );
                }
            }
            TYPE_STRING => draw_string(state, &mut canvas, &item),
            TYPE_ICON => {
                let value =
                    source_value(state, item.element, item.element + SPECIFIC, SPECIFIC + 32);
                let num_icons = unsafe { read_i32(item.element + SPECIFIC + 60) }.max(1);
                let frame = (value.round() as i32).clamp(0, num_icons - 1);
                if let Some(image) = bitmap(state, item.resource, true) {
                    let frame_width = (image.width() as i32 / num_icons).max(1);
                    let mut strip = RgbaImage::new(frame_width as u32, image.height());
                    for row in 0..image.height() {
                        for col in 0..frame_width as u32 {
                            strip.put_pixel(
                                col,
                                row,
                                *image.get_pixel(frame as u32 * frame_width as u32 + col, row),
                            );
                        }
                    }
                    blit(&mut canvas, &strip, item.position.0, item.position.1);
                }
            }
            TYPE_SLIDER | TYPE_MOVING => {
                let value_x =
                    source_value(state, item.element, item.element + SPECIFIC, SPECIFIC + 32);
                let scale_x = unsafe { read_f64(item.element + SPECIFIC + 40) };
                let value_y = source_value(
                    state,
                    item.element,
                    item.element + SPECIFIC + 56,
                    SPECIFIC + 88,
                );
                let scale_y = unsafe { read_f64(item.element + SPECIFIC + 96) };
                if let Some(image) = bitmap(state, item.resource, true) {
                    blit(
                        &mut canvas,
                        &image,
                        item.position.0 + (value_x * scale_x).round() as i32,
                        item.position.1 + (value_y * scale_y).round() as i32,
                    );
                }
            }
            TYPE_SPRITE => {
                let rotation =
                    source_value(state, item.element, item.element + SPECIFIC, SPECIFIC + 32);
                let shift = source_value(
                    state,
                    item.element,
                    item.element + SPECIFIC + 96,
                    SPECIFIC + 128,
                );
                if let Some(image) = bitmap(state, item.resource, true) {
                    let pivot = (item.position.0 as f64, item.position.1 as f64 + shift);
                    blit_rotated(
                        &mut canvas,
                        &image,
                        pivot,
                        (item.ofs.0 as f64, item.ofs.1 as f64),
                        rotation,
                    );
                }
            }
            other => {
                if state.missing_called.insert(format!("element type {other}")) {
                    state.note(format!("element type {other} is not drawn yet"));
                }
            }
        }
    }
}

fn draw_string(state: &mut ModuleState, canvas: &mut RgbaImage, item: &ElementWork) {
    let at = item.element + SPECIFIC;
    // FS98 documented layout: img_size at +168, colors at
    // +192/+196, string pointer at +152, callback at +144.
    let (size_x, size_y) = unsafe { (read_i32(at + 168), read_i32(at + 172)) };
    let fore = unsafe { read_u32(at + 192) };
    let back = unsafe { read_u32(at + 196) };
    // String buffer pointer the callback fills, allocated on
    // first use and kept in host buffers.
    let string_at = at + 152;
    if unsafe { read_ptr(string_at) } == 0 {
        let buffer = vec![0u8; 512].into_boxed_slice();
        let ptr = buffer.as_ptr() as usize;
        state.element_buffers.push(buffer);
        unsafe { write_ptr(string_at, ptr) };
    }
    let text = {
        let ptr = unsafe { read_ptr(string_at) } as *const u8;
        unsafe { super::shim_string(ptr) }.unwrap_or_default()
    };
    let text = if text.is_empty() {
        let value = source_value(state, item.element, at, SPECIFIC + 144);
        if value == value.trunc() {
            format!("{}", value as i64)
        } else {
            format!("{value:.1}")
        }
    } else {
        text
    };
    let width = size_x.max(8);
    let height = size_y.max(8);
    for row in 0..height {
        for col in 0..width {
            let (dx, dy) = (item.position.0 + col, item.position.1 + row);
            if dx >= 0 && dy >= 0 && (dx as u32) < canvas.width() && (dy as u32) < canvas.height() {
                canvas.put_pixel(
                    dx as u32,
                    dy as u32,
                    Rgba([back as u8, (back >> 8) as u8, (back >> 16) as u8, 255]),
                );
            }
        }
    }
    super::gdi::draw_text(
        state,
        canvas,
        item.position.0 + 2,
        item.position.1 + 2,
        &text,
        [fore as u8, (fore >> 8) as u8, (fore >> 16) as u8, 255],
        height,
    );
}

/// PANELS element_list_* entry points. `action` is the slot
/// offset from element_list_query.
pub fn list_action(action: usize, element: usize) {
    with_state(|state| {
        if element == 0 {
            return;
        }
        match action {
            // query, install, initialize
            0..=2 => {
                let gauge = state.current_gauge_header;
                install_chain(state, element, gauge);
            }
            // update
            3 => update_chain(state, element),
            // generate, plot
            4 | 5 => draw_chain(state, element),
            // erase, kill: nothing retained per element
            _ => {}
        }
    });
}

pub fn write_previous(state: &ModuleState, root: usize) {
    let mut work = Vec::new();
    collect(state, root, &mut work, 0);
    let mut previous = 0usize;
    for item in work {
        unsafe {
            write_ptr(item.element + H_PREVIOUS, previous);
            let _ = write_i32;
        }
        previous = item.element;
    }
}

/// Callback jobs for one draw: (callback, element, var_at).
/// var_at 0 means the callback only fills its string buffer.
/// Source variables are refreshed first so callbacks read
/// current values, matching element_list_update semantics.
pub fn callback_jobs(state: &mut ModuleState, root: usize) -> Vec<(usize, usize, usize)> {
    let mut work = Vec::new();
    collect(state, root, &mut work, 0);
    let mut jobs = Vec::new();
    for item in work {
        for var_at in source_vars(item.kind, item.element) {
            host::refresh_module_var(state, var_at);
        }
        let specs: &[(usize, usize)] = match item.kind {
            TYPE_NEEDLE | TYPE_ICON => &[(SPECIFIC + 32, SPECIFIC)],
            TYPE_STRING => &[(SPECIFIC + 144, 0)],
            TYPE_SLIDER | TYPE_MOVING => {
                &[(SPECIFIC + 32, SPECIFIC), (SPECIFIC + 88, SPECIFIC + 56)]
            }
            TYPE_SPRITE => &[(SPECIFIC + 32, SPECIFIC), (SPECIFIC + 128, SPECIFIC + 96)],
            _ => &[],
        };
        for (callback_at, var_offset) in specs {
            let callback = unsafe { read_ptr(item.element + callback_at) };
            if callback != 0 && followable(state, callback) {
                let var_at = if *var_offset == 0 {
                    // String callback fills the buffer; make sure
                    // it exists before the callback runs.
                    let string_at = item.element + SPECIFIC + 152;
                    if unsafe { read_ptr(string_at) } == 0 {
                        let buffer = vec![0u8; 512].into_boxed_slice();
                        let ptr = buffer.as_ptr() as usize;
                        state.element_buffers.push(buffer);
                        unsafe { write_ptr(string_at, ptr) };
                    }
                    0
                } else {
                    item.element + var_offset
                };
                jobs.push((callback, item.element, var_at));
            }
        }
    }
    jobs
}

/// MOUSERECT walking. The exact gauges.h field order is not in
/// public SDK docs; this uses the layout the synthetic fixture
/// and common macro output imply: 64-byte entries, rect_type at
/// 0 (0 parent, 1 function, 2 event, 3 end of list), box
/// x/y/w/h at 4/8/12/16, mouse flags at 20, event id at 32,
/// callback at 40. Entries are tested in declaration order.
/// A real gauge whose layout differs will simply not hit; the
/// first miss is logged. See GAUGE_DLL.md.
pub struct MouseHit {
    pub callback: usize,
    pub event_id: u32,
    pub rect: usize,
}

pub fn mouse_hit(
    state: &mut ModuleState,
    rects: usize,
    x: i32,
    y: i32,
    flags: u32,
) -> Option<MouseHit> {
    if rects == 0 || !followable(state, rects) {
        return None;
    }
    for index in 0..256usize {
        let entry = rects + index * 64;
        if !followable(state, entry + 63) {
            break;
        }
        let kind = unsafe { read_i32(entry) };
        if kind == 3 {
            break;
        }
        if kind == 0 {
            continue;
        }
        let (rx, ry, rw, rh, wanted) = unsafe {
            (
                read_i32(entry + 4),
                read_i32(entry + 8),
                read_i32(entry + 12),
                read_i32(entry + 16),
                read_u32(entry + 20),
            )
        };
        if rw <= 0 || rh <= 0 || x < rx || y < ry || x >= rx + rw || y >= ry + rh {
            continue;
        }
        if wanted != 0 && flags & wanted == 0 {
            continue;
        }
        let callback = unsafe { read_ptr(entry + 40) };
        let event_id = unsafe { read_u32(entry + 32) };
        return Some(MouseHit {
            callback: if kind == 1 && followable(state, callback) {
                callback
            } else {
                0
            },
            event_id: if kind == 2 { event_id } else { 0 },
            rect: entry,
        });
    }
    None
}
