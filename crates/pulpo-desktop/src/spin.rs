use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui_kit::component::{Icon, IconName, Sizable as _, Size};
use gpui_kit::{Context, ElementId, Hsla, IntoElement, ParentElement as _, Render, RenderOnce, Styled as _, Transformation, Window, div, percentage, px};

const TURN: Duration = Duration::from_millis(800);
const PULSE: Duration = Duration::from_millis(680);
const STILL: f32 = 0.3;
const DOT: f32 = 4.;
const GAP: f32 = 9.;
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Spins whatever the reduce-motion setting says: the kit's Spinner stops with it.
#[derive(IntoElement)]
pub struct Spin {
    id: ElementId,
    size: Size,
    color: Hsla,
}

impl Spin {
    pub fn new(id: impl Into<ElementId>, size: Size, color: Hsla) -> Self {
        Self { id: id.into(), size, color }
    }
}

struct Turning {
    size: Size,
    color: Hsla,
}

impl Render for Turning {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let turns = (START.elapsed().as_secs_f32() / TURN.as_secs_f32()).fract();
        div().child(Icon::new(IconName::Loader).with_size(self.size).text_color(self.color).transform(Transformation::rotate(percentage(turns))))
    }
}

impl RenderOnce for Spin {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let (size, color) = (self.size, self.color);
        window.use_keyed_state(self.id, cx, move |_, _| Turning { size, color })
    }
}

/// Four dots in a square that line up on one diagonal, then the other, whatever the reduce-motion setting says.
#[derive(IntoElement)]
pub struct Dots {
    id: ElementId,
    color: Hsla,
}

impl Dots {
    pub fn new(id: impl Into<ElementId>, color: Hsla) -> Self {
        Self { id: id.into(), color }
    }
}

struct Waving {
    color: Hsla,
}

/// Two opposite corners swap, each along a curve around the corner on its left, so all four line up halfway.
fn square(pulses: f32) -> [(f32, f32); 4] {
    let moving = (pulses.fract() / (1. - STILL)).min(1.);
    let t = if moving < 0.5 { 4. * moving.powi(3) } else { 1. - (2. - 2. * moving).powi(3) / 2. };
    let slash = pulses as u32 % 2 == 0;
    let curve = |from: (f32, f32), around: (f32, f32), to: (f32, f32)| {
        let (a, b, c) = ((1. - t) * (1. - t), 2. * t * (1. - t), t * t);
        (a * from.0 + b * around.0 + c * to.0, a * from.1 + b * around.1 + c * to.1)
    };
    let [top_left, top_right, bottom_left, bottom_right] = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)];
    if slash {
        [curve(top_left, bottom_left, bottom_right), top_right, bottom_left, curve(bottom_right, top_right, top_left)]
    } else {
        [top_left, curve(top_right, top_left, bottom_left), curve(bottom_left, bottom_right, top_right), bottom_right]
    }
}

impl Render for Waving {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let dots = square(START.elapsed().as_secs_f32() / PULSE.as_secs_f32());
        div().relative().size(px(DOT + GAP)).children(dots.map(|(x, y)| div().absolute().left(px(x * GAP)).top(px(y * GAP)).size(px(DOT)).rounded_full().bg(self.color)))
    }
}

impl RenderOnce for Dots {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let color = self.color;
        window.use_keyed_state(self.id, cx, move |_, _| Waving { color })
    }
}

const BLINK: Duration = Duration::from_millis(1100);

/// A dot that fades in and out whatever the reduce-motion setting says.
#[derive(IntoElement)]
pub struct Blink {
    id: ElementId,
    color: Hsla,
}

impl Blink {
    pub fn new(id: impl Into<ElementId>, color: Hsla) -> Self {
        Self { id: id.into(), color }
    }
}

struct Blinking {
    color: Hsla,
}

impl Render for Blinking {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let beat = (std::f32::consts::TAU * START.elapsed().as_secs_f32() / BLINK.as_secs_f32()).cos() * 0.5 + 0.5;
        div().size(px(8.)).rounded_full().bg(self.color).opacity(0.25 + 0.75 * beat)
    }
}

impl RenderOnce for Blink {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let color = self.color;
        window.use_keyed_state(self.id, cx, move |_, _| Blinking { color })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Render, TestAppContext, px, size};

    use super::*;

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Spin::new("spin", Size::Small, gpui_kit::rgb(0xffffff).into())
        }
    }

    #[test]
    fn the_dots_line_up_on_one_diagonal_then_the_other_and_rest_as_a_square() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let peak = (1. - STILL) / 2.;
        assert!(square(peak).iter().all(|&(x, y)| near(x + y, 1.)), "{:?}", square(peak));
        assert!(square(1. + peak).iter().all(|&(x, y)| near(x, y)), "{:?}", square(1. + peak));
        let corners = |dots: [(f32, f32); 4]| {
            let mut dots = dots.map(|(x, y)| ((x * 10.).round() as i32, (y * 10.).round() as i32));
            dots.sort();
            dots
        };
        assert_eq!(corners(square(0.9)), [(0, 0), (0, 10), (10, 0), (10, 10)], "at rest, a square");
        assert_eq!(corners(square(1. - STILL)), corners(square(0.)), "after a swap, the same square");
    }

    #[gpui_kit::test]
    fn keeps_requesting_frames_even_when_motion_is_reduced(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            assert!(cx.reduce_motion());
        });
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| Host);
        cx.run_until_parked();
        assert!(window.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap() > 0);
    }
}
