//! Where the canvas draws blocks, ports and connections. Canvas positions
//! are pixels at 100% zoom with the default 16 px interface font, so the
//! canvas scales with the interface font like the rest of the app.

use flow::{BlockKind, BlockType};
use gpui_kit::{Bounds, Modifiers, Pixels, Point, ScrollDelta, Size, point, px, size};

/// The interface font size that canvas positions are measured at.
pub(super) const BASE_REM: f32 = 16.;
pub(super) const HEADER: f32 = 36.;
pub(super) const ROW: f32 = 24.;
/// The diameter of a port's dot.
pub(super) const PORT: f32 = 10.;
/// How close a pointer must be to a port or connection to grab it, in
/// screen pixels.
pub(super) const GRAB: f32 = 12.;
pub(super) const MIN_ZOOM: f32 = 0.1;
/// Below this zoom, text would be too small to read, so blocks are drawn as
/// shapes with their titles. Large flows stay fast when the whole flow is in
/// view.
pub(super) const DETAIL_ZOOM: f32 = 0.5;
pub(super) const MAX_ZOOM: f32 = 2.;
/// The zooms the zoom buttons and shortcuts step through. 50% is the first
/// that shows blocks' text.
const ZOOM_STEPS: [f32; 10] = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1., 1.25, 1.5, 2.];
/// The space below a block's ports for a message of its last run, such as
/// an error.
pub(super) const MESSAGE: f32 = 36.;
/// The space below the ports of a block that shows nothing else.
const BODYLESS: f32 = 8.;
/// How far below the lower of two blocks a connection back to an earlier
/// block runs.
const LOOP_DROP: f32 = 40.;
/// How much a notch of a mouse wheel zooms, as a natural logarithm: about
/// 16%.
const WHEEL_ZOOM: f32 = 0.15;
/// The lines a mouse wheel scrolls for each notch by default.
pub(super) const NOTCH_LINES: f32 = if cfg!(target_os = "macos") { 1. } else { 3. };

pub(super) fn width(kind: &BlockKind) -> f32 {
    match kind {
        BlockKind::Note { width, .. } => width.unwrap_or(NOTE_SIZE.width),
        _ => match kind.block_type() {
            BlockType::Start
            | BlockType::HttpRequest
            | BlockType::Evaluate
            | BlockType::If
            | BlockType::Condition
            | BlockType::Validate
            | BlockType::Record
            | BlockType::List
            | BlockType::Template
            | BlockType::Display => 288.,
            _ => 208.,
        },
    }
}

/// How far down a Note its heading reaches, where it is taken to move it.
pub(super) const NOTE_HEADING: f32 = 40.;

/// The size of a Note that has not been resized.
pub(super) const NOTE_SIZE: Size<f32> = Size {
    width: 288.,
    height: 148.,
};

/// The height below the ports: a block's summary, or a Display block's
/// data. Blocks whose ports say all there is to say have none.
pub(super) fn body_height(kind: &BlockKind) -> f32 {
    match kind.block_type() {
        BlockType::Display => 176.,
        BlockType::Start
        | BlockType::Evaluate
        | BlockType::If
        | BlockType::Template
        | BlockType::Record => 56.,
        BlockType::Or
        | BlockType::Repeat
        | BlockType::For
        | BlockType::Collect
        | BlockType::Log
        | BlockType::Null
        | BlockType::Now
        | BlockType::Output
        | BlockType::Condition => BODYLESS,
        _ => 36.,
    }
}

/// A block's size with `rows` rows of ports, and room for a message of its
/// last run when it has one.
pub(super) fn block_size(kind: &BlockKind, rows: usize, message: bool) -> Size<f32> {
    if let BlockKind::Note { height, .. } = kind {
        return size(width(kind), height.unwrap_or(NOTE_SIZE.height));
    }

    let body = body_height(kind).max(if message { MESSAGE } else { 0. });
    size(width(kind), HEADER + ROW * rows as f32 + body)
}

/// The zoom a zoom button goes to from `zoom`: the next step in or out.
pub(super) fn step_zoom(zoom: f32, zoom_in: bool) -> f32 {
    // Zooms a pinch left between steps go to the nearest step past them.
    if zoom_in {
        ZOOM_STEPS.iter().copied().find(|&step| step > zoom + 0.005)
    } else {
        ZOOM_STEPS
            .iter()
            .copied()
            .rev()
            .find(|&step| step < zoom - 0.005)
    }
    .unwrap_or(zoom)
}

/// How far down a block the port of a row is.
pub(super) fn port_offset(row: usize) -> f32 {
    HEADER + ROW * row as f32 + ROW / 2.
}

/// The part of the canvas a view shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    /// The canvas position at the view's top-left corner.
    pub origin: Point<f32>,
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            origin: point(-48., -48.),
            zoom: 1.,
        }
    }
}

impl Viewport {
    /// Screen pixels for each canvas pixel.
    pub fn scale(&self, rem: Pixels) -> f32 {
        self.zoom * f32::from(rem) / BASE_REM
    }

    /// Where a canvas position is, relative to the view's top-left corner.
    pub fn to_view(self, position: Point<f32>, rem: Pixels) -> Point<Pixels> {
        let scale = self.scale(rem);
        point(
            px((position.x - self.origin.x) * scale),
            px((position.y - self.origin.y) * scale),
        )
    }

    /// The canvas position at a point relative to the view's top-left corner.
    pub fn to_canvas(self, position: Point<Pixels>, rem: Pixels) -> Point<f32> {
        let scale = self.scale(rem);
        point(
            self.origin.x + f32::from(position.x) / scale,
            self.origin.y + f32::from(position.y) / scale,
        )
    }

    /// Move the view by screen pixels.
    pub fn pan(&mut self, delta: Point<Pixels>, rem: Pixels) {
        let scale = self.scale(rem);
        self.origin.x -= f32::from(delta.x) / scale;
        self.origin.y -= f32::from(delta.y) / scale;
    }

    /// Zoom, keeping the canvas position under `anchor` where it is.
    pub fn zoom_around(&mut self, zoom: f32, anchor: Point<Pixels>, rem: Pixels) {
        let before = self.to_canvas(anchor, rem);
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let after = self.to_canvas(anchor, rem);
        self.origin.x += before.x - after.x;
        self.origin.y += before.y - after.y;
    }

    /// Follow a scroll over the view. A mouse wheel zooms around `anchor`
    /// and a trackpad pans; see [`from_wheel`]. Shift makes the wheel pan,
    /// and Ctrl/Cmd makes the trackpad zoom.
    pub fn scroll(
        &mut self,
        delta: ScrollDelta,
        wheel: bool,
        modifiers: Modifiers,
        anchor: Point<Pixels>,
        line_height: Pixels,
        rem: Pixels,
    ) {
        let pixels = delta.pixel_delta(line_height);
        // A wheel that only scrolls sideways, such as a tilt wheel, pans.
        let wheel = wheel && !modifiers.shift && pixels.y != px(0.);
        let secondary = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        if !wheel && !secondary && !modifiers.control {
            self.pan(pixels, rem);
            return;
        }

        let factor = match delta {
            ScrollDelta::Lines(lines) => (lines.y / NOTCH_LINES * WHEEL_ZOOM).exp(),
            ScrollDelta::Pixels(pixels) => (f32::from(pixels.y) * 0.004).exp(),
        };
        self.zoom_around(self.zoom * factor, anchor, rem);
    }

    /// The view that shows `content` whole in a view of `view` pixels, at
    /// no more than 100%.
    pub fn fit(content: Bounds<f32>, view: Size<Pixels>, rem: Pixels) -> Self {
        let margin = 48.;
        let rem = f32::from(rem) / BASE_REM;
        let width = (content.size.width + margin * 2.) * rem;
        let height = (content.size.height + margin * 2.) * rem;
        let zoom = (f32::from(view.width) / width)
            .min(f32::from(view.height) / height)
            .clamp(MIN_ZOOM, 1.);
        let scale = zoom * rem;

        Self {
            origin: point(
                content.origin.x + content.size.width / 2. - f32::from(view.width) / scale / 2.,
                content.origin.y + content.size.height / 2. - f32::from(view.height) / scale / 2.,
            ),
            zoom,
        }
    }

    /// The view moved as little as it takes to show `bounds` with a margin,
    /// or nothing when it already does. Bounds larger than the view show
    /// from their top-left corner.
    pub fn revealing(&self, bounds: Bounds<f32>, view: Size<Pixels>, rem: Pixels) -> Option<Self> {
        let margin = 24.;
        let visible = self.visible(view, rem);
        let axis = |start: f32, length: f32, shown: f32, shown_length: f32| {
            if length + margin * 2. > shown_length || start < shown + margin {
                start - margin
            } else if start + length > shown + shown_length - margin {
                start + length + margin - shown_length
            } else {
                shown
            }
        };
        let origin = point(
            axis(
                bounds.origin.x,
                bounds.size.width,
                visible.origin.x,
                visible.size.width,
            ),
            axis(
                bounds.origin.y,
                bounds.size.height,
                visible.origin.y,
                visible.size.height,
            ),
        );

        (origin != self.origin).then_some(Self { origin, ..*self })
    }

    /// The canvas area a view of `view` pixels shows.
    pub fn visible(&self, view: Size<Pixels>, rem: Pixels) -> Bounds<f32> {
        let scale = self.scale(rem);
        Bounds {
            origin: self.origin,
            size: size(
                f32::from(view.width) / scale,
                f32::from(view.height) / scale,
            ),
        }
    }
}

/// Whether a scroll comes from a mouse wheel rather than a trackpad. Wheels
/// scroll by lines and trackpads by pixels, except on X11, where trackpads
/// scroll by lines too. There, only whole notches are a wheel; fractions of
/// a notch, from a trackpad or a high-resolution wheel, are not.
pub(super) fn from_wheel(delta: ScrollDelta, x11: bool) -> bool {
    match delta {
        ScrollDelta::Pixels(_) => false,
        ScrollDelta::Lines(lines) if x11 => {
            let notches = lines.y / NOTCH_LINES;
            notches.round() != 0. && (notches - notches.round()).abs() < 0.01
        }
        ScrollDelta::Lines(_) => true,
    }
}

/// The control points of a connection's curve from an output to an input.
pub(super) fn wire(from: Point<f32>, to: Point<f32>) -> [Point<f32>; 4] {
    let reach = ((to.x - from.x).abs() / 2.).clamp(48., 240.);
    [
        from,
        point(from.x + reach, from.y),
        point(to.x - reach, to.y),
        to,
    ]
}

/// The curves a connection between two blocks is drawn with. A connection
/// back to an input left of its output, such as one closing a loop, runs
/// below both blocks, whose bottoms are `bottoms`, rather than behind them.
pub(super) fn route(from: Point<f32>, to: Point<f32>, bottoms: (f32, f32)) -> Vec<[Point<f32>; 4]> {
    if to.x >= from.x + 48. {
        return vec![wire(from, to)];
    }

    let below = bottoms.0.max(bottoms.1) + LOOP_DROP;
    let bend = 48.;
    let down = point(from.x, below);
    let up = point(to.x, below);
    let third = (up.x - down.x) / 3.;

    vec![
        // Out to the right and down below the blocks.
        [
            from,
            point(from.x + bend, from.y),
            point(from.x + bend, below),
            down,
        ],
        [
            down,
            point(down.x + third, below),
            point(down.x + third * 2., below),
            up,
        ],
        // Up and into the input from the left.
        [up, point(to.x - bend, below), point(to.x - bend, to.y), to],
    ]
}

/// A point along a cubic Bezier curve at `t` in `0..=1`.
fn bezier(curve: &[Point<f32>; 4], t: f32) -> Point<f32> {
    let u = 1. - t;
    let [a, b, c, d] = curve;
    point(
        u * u * u * a.x + 3. * u * u * t * b.x + 3. * u * t * t * c.x + t * t * t * d.x,
        u * u * u * a.y + 3. * u * u * t * b.y + 3. * u * t * t * c.y + t * t * t * d.y,
    )
}

/// How far a position is from a connection's curves.
pub(super) fn distance_to_wire(position: Point<f32>, curves: &[[Point<f32>; 4]]) -> f32 {
    const SEGMENTS: usize = 32;

    curves.iter().fold(f32::INFINITY, |mut best, curve| {
        let mut prev = curve[0];
        for step in 1..=SEGMENTS {
            let next = bezier(curve, step as f32 / SEGMENTS as f32);
            best = best.min(distance_to_segment(position, prev, next));
            prev = next;
        }
        best
    })
}

fn distance_to_segment(position: Point<f32>, start: Point<f32>, end: Point<f32>) -> f32 {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let length = dx * dx + dy * dy;
    let t = if length == 0. {
        0.
    } else {
        (((position.x - start.x) * dx + (position.y - start.y) * dy) / length).clamp(0., 1.)
    };

    (position.x - (start.x + t * dx)).hypot(position.y - (start.y + t * dy))
}

/// The rectangle between two corners, in either order.
pub(super) fn rectangle(a: Point<f32>, b: Point<f32>) -> Bounds<f32> {
    Bounds {
        origin: point(a.x.min(b.x), a.y.min(b.y)),
        size: size((a.x - b.x).abs(), (a.y - b.y).abs()),
    }
}

/// Whether `inner` lies wholly within `outer`.
pub(super) fn contains(outer: &Bounds<f32>, inner: &Bounds<f32>) -> bool {
    inner.origin.x >= outer.origin.x
        && inner.origin.y >= outer.origin.y
        && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width
        && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height
}

pub(super) fn intersects(a: &Bounds<f32>, b: &Bounds<f32>) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height
}

/// The smallest rectangle around all of `bounds`.
pub(super) fn union(bounds: impl IntoIterator<Item = Bounds<f32>>) -> Option<Bounds<f32>> {
    bounds.into_iter().reduce(|a, b| {
        let left = a.origin.x.min(b.origin.x);
        let top = a.origin.y.min(b.origin.y);
        let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
        let bottom = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
        Bounds {
            origin: point(left, top),
            size: size(right - left, bottom - top),
        }
    })
}
