use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui_kit::component::{Icon, IconName, Sizable as _, Size};
use gpui_kit::{Context, ElementId, Hsla, IntoElement, ParentElement as _, Render, RenderOnce, Styled as _, Transformation, Window, div, percentage, px};

const TURN: Duration = Duration::from_millis(800);
const WAVE: Duration = Duration::from_millis(1200);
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

/// Pulses whatever the reduce-motion setting says.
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

impl Render for Waving {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let waves = START.elapsed().as_secs_f32() / WAVE.as_secs_f32();
        div().flex().items_center().gap(px(4.)).children((0..3).map(|dot| {
            let height = (std::f32::consts::TAU * (waves - dot as f32 / 6.)).sin() * 0.5 + 0.5;
            div().size(px(5.)).rounded_full().bg(self.color).opacity(0.3 + 0.7 * height)
        }))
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
