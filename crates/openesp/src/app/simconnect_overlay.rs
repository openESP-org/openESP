//! Rasterizes the SimConnect menu bar and text over the scene
//! with the same CPU text stack as the launcher. The renderer
//! composites the image; this module only draws it and reports
//! where the menu items landed so clicks can pick them.

use ab_glyph::FontArc;
use esp_simconnect::Overlay;
use image::{Rgba, RgbaImage};
use imageproc::drawing::{draw_text_mut, text_size};

const BAR_HEIGHT: f32 = 26.0;
const ROW_HEIGHT: f32 = 24.0;
const FONT_SIZE: f32 = 15.0;
const BAR: Rgba<u8> = Rgba([16, 20, 28, 220]);
const TEXT: Rgba<u8> = Rgba([235, 240, 245, 255]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hit {
    pub rect: [f32; 4],
    pub event_id: u32,
    /// The item has sub-items; a click opens or closes it instead
    /// of selecting it.
    pub parent: bool,
}

pub(super) struct Painter {
    font: Option<FontArc>,
    last: Option<(Overlay, Option<u32>, u32, u32)>,
    hits: Vec<Hit>,
}

impl Painter {
    pub(super) fn new() -> Self {
        let (font, _) = super::launcher::load_fonts();
        Self {
            font,
            last: None,
            hits: Vec::new(),
        }
    }

    pub(super) fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        self.hits
            .iter()
            .find(|hit| {
                x >= f64::from(hit.rect[0])
                    && x < f64::from(hit.rect[0] + hit.rect[2])
                    && y >= f64::from(hit.rect[1])
                    && y < f64::from(hit.rect[1] + hit.rect[3])
            })
            .copied()
    }

    fn text_width(&self, text: &str) -> f32 {
        self.font.as_ref().map_or(text.len() as f32 * 8.0, |font| {
            text_size(FONT_SIZE, font, text).0 as f32
        })
    }

    fn draw_text(&self, image: &mut RgbaImage, text: &str, x: f32, y: f32, color: Rgba<u8>) {
        if let Some(font) = &self.font {
            draw_text_mut(image, color, x as i32, y as i32, FONT_SIZE, font, text);
        }
    }

    /// The image to composite, when it changed since the last
    /// call: `Some(Some(image))`, `Some(None)` to clear, or `None`
    /// for no change.
    pub(super) fn image(
        &mut self,
        overlay: &Overlay,
        open_menu: Option<u32>,
        width: u32,
        height: u32,
    ) -> Option<Option<RgbaImage>> {
        let key = (overlay.clone(), open_menu, width, height);
        if self.last.as_ref() == Some(&key) {
            return None;
        }
        self.last = Some(key);
        self.hits.clear();
        if overlay.menu_items.is_empty() && overlay.text.is_none() {
            return Some(None);
        }
        let mut image = RgbaImage::new(width.max(1), height.max(1));
        if !overlay.menu_items.is_empty() {
            fill(&mut image, [0.0, 0.0, width as f32, BAR_HEIGHT], BAR);
            let mut x = 6.0;
            for item in &overlay.menu_items {
                let item_width = self.text_width(&item.label) + 16.0;
                self.draw_text(&mut image, &item.label, x + 8.0, 5.0, TEXT);
                self.hits.push(Hit {
                    rect: [x, 0.0, item_width, BAR_HEIGHT],
                    event_id: item.event_id,
                    parent: !item.sub_items.is_empty(),
                });
                if open_menu == Some(item.event_id) && !item.sub_items.is_empty() {
                    let menu_width = item
                        .sub_items
                        .iter()
                        .map(|sub| self.text_width(&sub.label) + 16.0)
                        .fold(0.0, f32::max);
                    fill(
                        &mut image,
                        [
                            x,
                            BAR_HEIGHT,
                            menu_width,
                            ROW_HEIGHT * item.sub_items.len() as f32,
                        ],
                        BAR,
                    );
                    for (index, sub) in item.sub_items.iter().enumerate() {
                        let y = BAR_HEIGHT + ROW_HEIGHT * index as f32;
                        self.draw_text(&mut image, &sub.label, x + 8.0, y + 4.0, TEXT);
                        self.hits.push(Hit {
                            rect: [x, y, menu_width, ROW_HEIGHT],
                            event_id: sub.event_id,
                            parent: false,
                        });
                    }
                }
                x += item_width;
            }
        }
        if let Some(text) = &overlay.text {
            let lines: Vec<&str> = text.text.lines().take(20).collect();
            let box_width = lines
                .iter()
                .map(|line| self.text_width(line) + 20.0)
                .fold(0.0, f32::max)
                .min(width as f32);
            let box_height = 10.0 + ROW_HEIGHT * lines.len().max(1) as f32;
            let top = if overlay.menu_items.is_empty() {
                8.0
            } else {
                BAR_HEIGHT + 8.0
            };
            fill(
                &mut image,
                [8.0, top, box_width, box_height],
                Rgba([0, 0, 0, 180]),
            );
            let color = Rgba([text.color[0], text.color[1], text.color[2], 255]);
            for (index, line) in lines.iter().enumerate() {
                self.draw_text(
                    &mut image,
                    line,
                    18.0,
                    top + 5.0 + ROW_HEIGHT * index as f32,
                    color,
                );
            }
        }
        Some(Some(image))
    }
}

fn fill(image: &mut RgbaImage, rect: [f32; 4], color: Rgba<u8>) {
    let x0 = rect[0].max(0.0) as u32;
    let y0 = rect[1].max(0.0) as u32;
    let x1 = ((rect[0] + rect[2]).max(0.0) as u32).min(image.width());
    let y1 = ((rect[1] + rect[3]).max(0.0) as u32).min(image.height());
    for y in y0..y1 {
        for x in x0..x1 {
            image.put_pixel(x, y, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_simconnect::{MenuItem, OverlayText};

    #[test]
    fn rasterizes_menu_bar_and_text_with_hits() {
        let overlay = Overlay {
            menu_items: vec![MenuItem {
                label: "Add-ons".into(),
                event_id: 50,
                data: 7,
                sub_items: vec![MenuItem {
                    label: "Say hello".into(),
                    event_id: 51,
                    data: 9,
                    sub_items: Vec::new(),
                }],
            }],
            text: Some(OverlayText {
                text: "Hello\nWorld".into(),
                color: [255, 255, 255],
                menu: false,
            }),
        };
        let mut painter = Painter {
            font: None,
            last: None,
            hits: Vec::new(),
        };
        let image = painter
            .image(&overlay, Some(50), 640, 400)
            .expect("changed")
            .expect("image");
        // Measured pixels: the bar, dropdown and text box are
        // painted even without a font, the rest stays clear.
        let painted = |rect: [u32; 4]| {
            (rect[1]..rect[1] + rect[3])
                .flat_map(|y| (rect[0]..rect[0] + rect[2]).map(move |x| (x, y)))
                .filter(|(x, y)| image.get_pixel(*x, *y)[3] > 0)
                .count()
        };
        assert_eq!(painted([0, 0, 640, 26]), 640 * 26);
        assert!(painted([6, 26, 80, 24]) > 0);
        assert!(painted([8, 34, 60, 58]) > 0);
        assert_eq!(painted([400, 300, 100, 50]), 0);
        let parent = painter.hit(10.0, 10.0).expect("parent hit");
        assert_eq!((parent.event_id, parent.parent), (50, true));
        let sub = painter.hit(10.0, 30.0).expect("sub hit");
        assert_eq!((sub.event_id, sub.parent), (51, false));
        assert!(painter.hit(400.0, 300.0).is_none());
        // Unchanged overlay does not repaint; empty clears.
        assert!(painter.image(&overlay, Some(50), 640, 400).is_none());
        assert_eq!(
            painter.image(&Overlay::default(), None, 640, 400),
            Some(None)
        );
    }
}
