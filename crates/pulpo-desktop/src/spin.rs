use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui_kit::component::{Icon, IconName, Sizable as _, Size};
use gpui_kit::{App, AppContext as _, Context, ElementId, Entity, Global, Hsla, IntoElement, ParentElement as _, Render, RenderOnce, Styled as _, Task, Transformation, WeakEntity, Window, div, percentage, px};

const TICK: Duration = Duration::from_millis(33);
const TURN: Duration = Duration::from_millis(800);
const PULSE: Duration = Duration::from_millis(680);
const STILL: f32 = 0.3;
const DOT: f32 = 4.;
const GAP: f32 = 9.;
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// One timer for every indicator on screen, so several of them cost one redraw per tick.
struct Beat {
    _tick: Task<()>,
}

struct Shared(WeakEntity<Beat>);

impl Global for Shared {}

fn beat<S: 'static>(cx: &mut Context<S>) -> Entity<Beat> {
    let beat = cx.try_global::<Shared>().and_then(|shared| shared.0.upgrade()).unwrap_or_else(|| {
        let beat = cx.new(|cx| Beat {
            _tick: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }),
        });
        cx.set_global(Shared(beat.downgrade()));
        beat
    });
    cx.observe(&beat, |_, _, cx| cx.notify()).detach();
    beat
}

#[cfg(test)]
pub fn ticking(cx: &App) -> bool {
    cx.try_global::<Shared>().is_some_and(|shared| shared.0.upgrade().is_some())
}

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
    _beat: Entity<Beat>,
}

impl Render for Turning {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let turns = (START.elapsed().as_secs_f32() / TURN.as_secs_f32()).fract();
        div().child(Icon::new(IconName::Loader).with_size(self.size).text_color(self.color).transform(Transformation::rotate(percentage(turns))))
    }
}

impl RenderOnce for Spin {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (size, color) = (self.size, self.color);
        window.use_keyed_state(self.id, cx, move |_, cx| Turning { size, color, _beat: beat(cx) })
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
    _beat: Entity<Beat>,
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dots = square(START.elapsed().as_secs_f32() / PULSE.as_secs_f32());
        div().relative().size(px(DOT + GAP)).children(dots.map(|(x, y)| div().absolute().left(px(x * GAP)).top(px(y * GAP)).size(px(DOT)).rounded_full().bg(self.color)))
    }
}

impl RenderOnce for Dots {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color;
        window.use_keyed_state(self.id, cx, move |_, cx| Waving { color, _beat: beat(cx) })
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
    _beat: Entity<Beat>,
}

impl Render for Blinking {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let beat = (std::f32::consts::TAU * START.elapsed().as_secs_f32() / BLINK.as_secs_f32()).cos() * 0.5 + 0.5;
        div().size(px(8.)).rounded_full().bg(self.color).opacity(0.25 + 0.75 * beat)
    }
}

impl RenderOnce for Blink {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color;
        window.use_keyed_state(self.id, cx, move |_, cx| Blinking { color, _beat: beat(cx) })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{Render, TestAppContext, WindowHandle, px, size};

    use super::*;

    struct Host {
        renders: usize,
        all: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let white = gpui_kit::rgb(0xffffff).into();
            div().child(Spin::new("spin", Size::Small, white)).when(self.all, |host| host.child(Dots::new("dots", white)).child(Blink::new("blink", white)))
        }
    }

    fn open(cx: &mut TestAppContext, all: bool) -> WindowHandle<Host> {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            assert!(cx.reduce_motion());
        });
        let window = cx.open_window(size(px(100.), px(100.)), move |_, _| Host { renders: 0, all });
        cx.run_until_parked();
        window
    }

    fn renders_per_tick(cx: &mut TestAppContext, window: WindowHandle<Host>) -> usize {
        let before = window.update(cx, |host, _, _| host.renders).unwrap();
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        window.update(cx, |host, _, _| host.renders).unwrap() - before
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
    fn ticks_on_a_timer_even_when_motion_is_reduced(cx: &mut TestAppContext) {
        let window = open(cx, false);
        assert_eq!(window.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap(), 0);
        assert_eq!(renders_per_tick(cx, window), 1);
        assert_eq!(renders_per_tick(cx, window), 1);
    }

    #[gpui_kit::test]
    fn several_indicators_share_one_tick(cx: &mut TestAppContext) {
        let window = open(cx, true);
        assert_eq!(renders_per_tick(cx, window), 1);
        assert_eq!(renders_per_tick(cx, window), 1);
    }
}
