//! A layered frame: named surfaces, each with a stable rect and a dirty key.
//!
//! The inline live region and the full-screen workspace are both composed of
//! regions that change at different rates — the composer on a keystroke, the
//! strip at the animation cadence, the footer only when session state moves.
//! Rendering them into one buffer through one closure re-derives every region
//! on every frame. A [`Scene`] gives each region an identity ([`SurfaceId`]),
//! a rect and a caller-provided `key`: a surface whose key and rect are
//! unchanged is not re-rendered, and [`Scene::compose`] blits the layers in
//! the order they were added (later over earlier), like helix's compositor.
//!
//! Pure: no terminal I/O, no clock. The cache is caller-owned so a draw path
//! can keep it across frames ([`SurfaceCache`]) and a unit test can keep it in
//! a local. `term.rs` still does the one Buffer diff and the synchronized
//! commit frame — this module only decides which regions are rebuilt and how
//! they stack.
//!
//! See `docs/research/tui-rendering.md`.

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// One named region of a frame. The identity is what a cache is keyed on, so a
/// region that disappears for a frame and comes back does not inherit stale
/// cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceId {
    /// The screen-owning mode's conversation window.
    Conversation,
    /// The pinned user prompt above the conversation.
    Pin,
    /// The conversation's scrollbar column.
    Scrollbar,
    /// The streaming strip above the composer.
    Strip,
    /// The input box (rules + wrapped draft).
    Composer,
    /// The band below the box (palette, shortcuts, `@` picker, …).
    Band,
    /// The session footer line.
    Footer,
    /// The agent roster below the footer.
    AgentBar,
    /// The live region painted into the bottom of a full-screen frame.
    Live,
}

struct CachedSurface {
    rect: Rect,
    key: u64,
    buf: Buffer,
}

/// The surfaces of the previous frame, keyed by identity. Caller-owned so the
/// draw path keeps it across frames; [`Scene::new`] borrows it mutably.
#[derive(Default)]
pub struct SurfaceCache {
    slots: HashMap<SurfaceId, CachedSurface>,
}

impl SurfaceCache {
    /// Drop every cached surface. A purge rebuild (`reflow`, a resize, an
    /// overlay that cleared the escape surface) is the one place old cells are
    /// known not to be on screen any more.
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// How many surfaces are cached — telemetry for tests and the draw path.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// One frame's layers over a shared [`SurfaceCache`]. Build it per frame,
/// call [`surface`](Self::surface) in paint order, then
/// [`compose`](Self::compose) into the frame buffer.
pub struct Scene<'a> {
    area: Rect,
    cache: &'a mut SurfaceCache,
    order: Vec<SurfaceId>,
    hits: usize,
    rebuilds: usize,
}

impl<'a> Scene<'a> {
    /// A frame over `area` reusing `cache`. The cache is not cleared: a
    /// surface whose key and rect still match is reused.
    #[must_use]
    pub fn new(area: Rect, cache: &'a mut SurfaceCache) -> Self {
        Self {
            area,
            cache,
            order: Vec::new(),
            hits: 0,
            rebuilds: 0,
        }
    }

    /// Add (or update) the surface `id` at `rect`, rendering it only when its
    /// rect or `key` differs from the cached copy. The layers are composed in
    /// call order, so a later surface paints over an earlier one.
    ///
    /// `key` must change whenever the rendered cells would change; the rect is
    /// compared separately, so a resize never reuses a stale geometry.
    pub fn surface(
        &mut self,
        id: SurfaceId,
        rect: Rect,
        key: u64,
        render: impl FnOnce(Rect, &mut Buffer),
    ) {
        self.order.push(id);
        if let Some(cached) = self.cache.slots.get_mut(&id)
            && cached.rect == rect
        {
            if cached.key == key {
                self.hits += 1;
                return;
            }
            cached.buf.reset();
            render(rect, &mut cached.buf);
            cached.key = key;
            self.rebuilds += 1;
            return;
        }
        let mut buf = Buffer::empty(rect);
        render(rect, &mut buf);
        self.cache
            .slots
            .insert(id, CachedSurface { rect, key, buf });
        self.rebuilds += 1;
    }

    /// Blit every surface added this frame into `out`, in call order, clipped
    /// to both the surface's rect and the frame's own area. Cells are copied
    /// verbatim (including their `CellDiffOption`), so an image carrier a
    /// surface reserved survives composition.
    pub fn compose(&self, out: &mut Buffer) {
        let frame = intersect(self.area, out.area);
        for id in &self.order {
            let Some(surface) = self.cache.slots.get(id) else {
                continue;
            };
            let clip = intersect(frame, surface.rect);
            if clip.width == 0 || clip.height == 0 {
                continue;
            }
            let out_w = usize::from(out.area.width);
            let src_w = usize::from(surface.buf.area.width);
            let copy_w = usize::from(clip.width);
            for y in clip.y..clip.bottom() {
                let out_y = usize::from(y - out.area.y);
                let out_x = usize::from(clip.x - out.area.x);
                let src_y = usize::from(y - surface.buf.area.y);
                let src_x = usize::from(clip.x - surface.buf.area.x);
                let dst_start = out_y * out_w + out_x;
                let src_start = src_y * src_w + src_x;
                out.content[dst_start..dst_start + copy_w]
                    .clone_from_slice(&surface.buf.content[src_start..src_start + copy_w]);
            }
        }
    }

    /// Surfaces reused this frame (rect and key both matched).
    #[must_use]
    pub const fn hits(&self) -> usize {
        self.hits
    }

    /// Surfaces re-rendered this frame.
    #[must_use]
    pub const fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

/// The overlap of two rects; empty when they do not touch.
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());
    Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use ratatui::style::{Color, Style};
    use ratatui::text::Line;
    use ratatui::widgets::{Paragraph, Widget};

    use super::*;

    fn frame(w: u16, h: u16) -> Buffer {
        Buffer::empty(Rect::new(0, 0, w, h))
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn an_unchanged_surface_is_not_rebuilt() {
        let mut cache = SurfaceCache::default();
        let calls = Rc::new(Cell::new(0));
        for _ in 0..3 {
            let mut scene = Scene::new(Rect::new(0, 0, 10, 2), &mut cache);
            let calls = Rc::clone(&calls);
            scene.surface(SurfaceId::Footer, Rect::new(0, 1, 10, 1), 7, |rect, buf| {
                calls.set(calls.get() + 1);
                Paragraph::new("footer").render(rect, buf);
            });
            assert_eq!(scene.hits() + scene.rebuilds(), 1);
        }
        assert_eq!(calls.get(), 1, "the same key and rect render once");
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_changed_key_rebuilds() {
        let mut cache = SurfaceCache::default();
        let calls = Rc::new(Cell::new(0));
        for key in [1u64, 1, 2] {
            let mut scene = Scene::new(Rect::new(0, 0, 10, 2), &mut cache);
            let calls = Rc::clone(&calls);
            scene.surface(
                SurfaceId::Strip,
                Rect::new(0, 0, 10, 1),
                key,
                |rect, buf| {
                    calls.set(calls.get() + 1);
                    Paragraph::new("strip").render(rect, buf);
                },
            );
        }
        assert_eq!(calls.get(), 2, "a new key re-renders; the repeat does not");
    }

    #[test]
    fn a_moved_surface_rebuilds_even_with_the_same_key() {
        let mut cache = SurfaceCache::default();
        let calls = Rc::new(Cell::new(0));
        for y in [0u16, 0, 1] {
            let mut scene = Scene::new(Rect::new(0, 0, 10, 3), &mut cache);
            let calls = Rc::clone(&calls);
            scene.surface(
                SurfaceId::Composer,
                Rect::new(0, y, 10, 1),
                5,
                |rect, buf| {
                    calls.set(calls.get() + 1);
                    Paragraph::new("box").render(rect, buf);
                },
            );
        }
        assert_eq!(calls.get(), 2, "the rect is part of the identity");
    }

    #[test]
    fn later_surfaces_paint_over_earlier_ones() {
        let mut cache = SurfaceCache::default();
        let mut scene = Scene::new(Rect::new(0, 0, 6, 1), &mut cache);
        scene.surface(SurfaceId::Band, Rect::new(0, 0, 6, 1), 1, |area, buf| {
            Paragraph::new("aaaaaa").render(area, buf);
        });
        scene.surface(SurfaceId::Footer, Rect::new(2, 0, 2, 1), 1, |area, buf| {
            Paragraph::new("bb").render(area, buf);
        });
        let mut out = frame(6, 1);
        scene.compose(&mut out);
        assert_eq!(row(&out, 0), "aabbaa");
    }

    #[test]
    fn compose_clips_to_the_frame_and_the_surface() {
        let mut cache = SurfaceCache::default();
        let mut scene = Scene::new(Rect::new(1, 0, 4, 1), &mut cache);
        scene.surface(SurfaceId::Strip, Rect::new(0, 0, 10, 1), 1, |area, buf| {
            Paragraph::new("0123456789").render(area, buf);
        });
        let mut out = frame(6, 1);
        scene.compose(&mut out);
        // Columns 1..5 only; everything outside the frame's own area stays blank.
        assert_eq!(row(&out, 0), " 1234 ");
    }

    #[test]
    fn a_surface_not_added_this_frame_is_not_painted() {
        let mut cache = SurfaceCache::default();
        let mut first = Scene::new(Rect::new(0, 0, 4, 1), &mut cache);
        first.surface(SurfaceId::Footer, Rect::new(0, 0, 4, 1), 1, |area, buf| {
            Paragraph::new("xxxx").render(area, buf);
        });
        let mut second = Scene::new(Rect::new(0, 0, 4, 1), &mut cache);
        second.surface(SurfaceId::Band, Rect::new(0, 0, 4, 1), 1, |area, buf| {
            Paragraph::new("yy").render(area, buf);
        });
        let mut out = frame(4, 1);
        second.compose(&mut out);
        assert_eq!(row(&out, 0), "yy  ");
    }

    #[test]
    fn a_composed_cell_keeps_its_style() {
        let mut cache = SurfaceCache::default();
        let mut scene = Scene::new(Rect::new(0, 0, 2, 1), &mut cache);
        scene.surface(SurfaceId::Footer, Rect::new(0, 0, 2, 1), 1, |area, buf| {
            Paragraph::new(Line::styled("hi", Style::new().fg(Color::Red))).render(area, buf);
        });
        let mut out = frame(2, 1);
        scene.compose(&mut out);
        assert_eq!(out[(0, 0)].fg, Color::Red);
    }

    #[test]
    fn clearing_the_cache_forces_a_rebuild() {
        let mut cache = SurfaceCache::default();
        let calls = Rc::new(Cell::new(0));
        let draw = |cache: &mut SurfaceCache| {
            let mut scene = Scene::new(Rect::new(0, 0, 4, 1), cache);
            let calls = Rc::clone(&calls);
            scene.surface(SurfaceId::Strip, Rect::new(0, 0, 4, 1), 1, |area, buf| {
                calls.set(calls.get() + 1);
                Paragraph::new("s").render(area, buf);
            });
        };
        draw(&mut cache);
        cache.clear();
        draw(&mut cache);
        assert_eq!(calls.get(), 2);
    }
}
