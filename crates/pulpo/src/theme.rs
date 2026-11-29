use std::sync::Arc;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, ThemeStyled as _, ThemeMode, v_flex};
use gpui_kit::{App, Div, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, hsla, px, rgb, rgba};

pub fn pane_header() -> Pixels {
    px(40.)
}

pub fn text() -> Pixels {
    px(13.)
}

pub fn icon_size() -> Pixels {
    px(16.)
}

/// The kit's focused input outline, for a bordered box around a borderless input.
pub fn focus_outline<E: Styled + ParentElement>(el: E, focused: bool, window: &Window, cx: &App) -> E {
    if focused { el.focus_ring_style(window, cx) } else { el }
}

/// The kit draws a button's icon at three quarters of the button, whatever size the icon asks for.
pub fn icon_button(id: impl Into<ElementId>, icon: Icon) -> Button {
    Button::new(id).ghost().with_size(Size::Size(icon_size() / 0.75)).icon(icon).size_6().cursor_pointer()
}

pub fn terminal_text() -> Pixels {
    px(13.)
}

/// Lines terminal text up with the pane titles and the panel's tab icons.
pub fn terminal_inset() -> Pixels {
    px(16.)
}

pub fn terminal_cursor() -> Hsla {
    rgb(0xE3E4E7).into()
}

/// Close buttons that sit over other content.
pub fn raised() -> Hsla {
    rgb(0x2E3037).into()
}

/// Something needs the owner: a decision, or output not read yet. Louder than work going on.
pub fn attention() -> Hsla {
    rgb(0xF2559E).into()
}

pub fn working() -> Hsla {
    rgb(0x8FA4FF).into()
}

pub fn pull_merged() -> Hsla {
    rgb(0xA371F7).into()
}

pub fn quiet() -> Hsla {
    rgb(0x595A5C).into()
}

/// The diff's success and danger tint, over the background.
pub fn added() -> Hsla {
    rgb(0x223830).into()
}

pub fn removed() -> Hsla {
    rgb(0x412527).into()
}

pub fn match_bg() -> Hsla {
    rgb(0x5C4813).into()
}

pub fn terminal_selection() -> Hsla {
    rgba(0x5E6AD270).into()
}

pub fn empty_state(id: &'static str, icon: Icon, title: &'static str, hint: &'static str, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .id(id)
        .test_support()
        .aria_label(title)
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .text_size(text())
        .child(icon.size(icon_size()).text_color(muted))
        .child(div().mt_1().child(title))
        .child(div().max_w(px(280.)).text_center().text_color(muted).child(hint))
}

/// The kit's dialog titles are bigger than the rest of the text.
pub fn dialog_title(title: impl Into<SharedString>) -> Div {
    div().text_size(text()).child(title.into())
}

const BACKGROUND: u32 = 0x090909;

pub fn apply(cx: &mut App) {
    set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(8.);
        // The kit sizes its text at 0.875 rem: this makes it 13px, like the rest.
        theme.font_size = text() / 0.875;
        theme.mono_font_size = text();
        let mut highlight = (*theme.highlight_theme).clone();
        highlight.style.editor_background = Some(rgb(BACKGROUND).into());
        highlight.style.syntax = serde_json::from_value(serde_json::json!({
            "attribute": {"color": "#BB9AF7"},
            "boolean": {"color": "#FF9E64"},
            "comment": {"color": "#6E7280"},
            "comment.doc": {"color": "#6E7280"},
            "constant": {"color": "#FF9E64"},
            "constructor": {"color": "#E5C07B"},
            "emphasis": {"font_style": "italic"},
            "emphasis.strong": {"font_weight": 700},
            "enum": {"color": "#E5C07B"},
            "function": {"color": "#C3A6FF"},
            "keyword": {"color": "#7AA2F7"},
            "label": {"color": "#F7768E"},
            "link_text": {"color": "#7AA2F7"},
            "link_uri": {"color": "#7AA2F7"},
            "number": {"color": "#FF9E64"},
            "operator": {"color": "#89DDFF"},
            "preproc": {"color": "#7AA2F7"},
            "property": {"color": "#F7768E"},
            "string": {"color": "#9ECE6A"},
            "string.escape": {"color": "#89DDFF"},
            "string.regex": {"color": "#89DDFF"},
            "string.special": {"color": "#9ECE6A"},
            "string.special.symbol": {"color": "#9ECE6A"},
            "tag": {"color": "#F7768E"},
            "text.literal": {"color": "#9ECE6A"},
            "title": {"color": "#7AA2F7", "font_weight": 600},
            "type": {"color": "#E5C07B"},
            "variable.special": {"color": "#F7768E"}
        }))
        .expect("Pulpo's syntax colors parse");
        theme.highlight_theme = Arc::new(highlight);
        let t = &mut theme.colors;
        t.background = rgb(BACKGROUND).into();
        for c in [&mut t.sidebar, &mut t.popover, &mut t.title_bar, &mut t.tab_bar] {
            *c = rgb(0x101012).into();
        }
        for c in [&mut t.border, &mut t.sidebar_border, &mut t.title_bar_border, &mut t.input] {
            *c = rgb(0x232429).into();
        }
        for c in [&mut t.primary, &mut t.ring, &mut t.sidebar_primary, &mut t.button_primary] {
            *c = rgb(0x5E6AD2).into();
        }
        t.button_primary_hover = rgb(0x6E79DA).into();
        t.button_primary_active = rgb(0x5560C2).into();
        t.button_primary_foreground = rgb(0xFFFFFF).into();
        for c in [&mut t.foreground, &mut t.sidebar_foreground] {
            *c = rgb(0xE3E4E7).into();
        }
        t.muted_foreground = rgb(0x97979A).into();
        for c in [&mut t.accent, &mut t.sidebar_accent, &mut t.list_hover, &mut t.list_active] {
            *c = rgb(0x1E2025).into();
        }
        t.overlay = hsla(0., 0., 0., 0.);
        t.danger = rgb(0xEB5757).into();
        t.success = rgb(0x4CB782).into();
        t.warning = rgb(0xFCC581).into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn applies_pulpo_dark(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply(cx);
            assert_eq!(cx.theme().background, gpui_kit::rgb(0x090909).into());
            assert_eq!(cx.theme().primary, gpui_kit::rgb(0x5E6AD2).into());
            assert_eq!(cx.theme().overlay.a, 0.);
            assert_eq!(cx.theme().font_size * 0.875, text());
            assert_eq!(cx.global::<gpui_kit::base::Theme>().tokens.typography.mono_md.size, text());
            assert_eq!(cx.theme().highlight_theme.style.editor_background, Some(cx.theme().background));
        });
    }

    #[gpui_kit::test]
    fn turns_motion_off_so_dialogs_and_toasts_appear_instantly(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(false);
            apply(cx);
            assert!(cx.reduce_motion());
        });
    }
}
