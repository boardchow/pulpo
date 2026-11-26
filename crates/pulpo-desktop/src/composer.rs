use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::attachment::{Attachment, AttachmentContent, AttachmentGroup, AttachmentMedia, AttachmentTitle};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Enter, Escape, InputEvent, MoveDown, MoveUp, Textarea, TextareaState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardEntry, Context, Entity, Image, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, px,
};
use pulpo_server::acp;
use pulpo_server::proto::{ChatInfo, ChatStatus, ToServer};
use pulpo_server::transcript;

use crate::keys::FocusComposer;
use crate::model::Model;
use crate::theme;

const MAX_FILES: usize = 20_000;
const SHOWN: usize = 8;

#[derive(Clone, PartialEq)]
struct Choice {
    value: String,
    name: SharedString,
}

impl SelectItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

/// The mode select when `option` is None, else that config option's select.
#[derive(Clone, PartialEq)]
struct Picker {
    option: Option<String>,
    choices: Vec<Choice>,
    current: String,
}

/// The `/` or `@` being completed, from `start` to the cursor.
struct Menu {
    slash: bool,
    start: usize,
    query: String,
    selected: usize,
}

pub struct Composer {
    model: Entity<Model>,
    input: Entity<TextareaState>,
    files: Vec<PathBuf>,
    images: Vec<Arc<Image>>,
    menu: Option<Menu>,
    found: Vec<String>,
    pickers: Vec<(Picker, Entity<SelectState<Vec<Choice>>>, Subscription)>,
    _walk: Task<()>,
    _input: Subscription,
}

pub fn composes(chat: &ChatInfo) -> bool {
    !chat.read_only && chat.status != ChatStatus::Failed
}

impl Composer {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true));
        let _input = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => {
                if !this.confirm(window, cx) {
                    this.send(window, cx);
                }
            }
            InputEvent::Change => this.complete(cx),
            _ => {}
        });
        Self { model, input, files: vec![], images: vec![], menu: None, found: vec![], pickers: vec![], _walk: Task::ready(()), _input }
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).current_chat().is_some_and(composes) {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() && self.files.is_empty() && self.images.is_empty() {
            return;
        }
        let m = self.model.read(cx);
        let Some(workspace) = m.current_chat().filter(|_| m.link.is_some()).map(|c| c.workspace) else { return };
        let images = self.images.drain(..).map(|image| transcript::Image { mime: image.format.mime_type().into(), data: transcript::base64(&image.bytes) }).collect();
        m.send(&ToServer::Prompt { workspace, text, images, files: std::mem::take(&mut self.files) });
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn complete(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = self.input.read_with(cx, |input, _| (input.value(), input.cursor()));
        let menu = trigger(&text, cursor);
        if menu.as_ref().is_some_and(|m| !m.slash) && !self.menu.as_ref().is_some_and(|m| !m.slash) {
            self.walk(cx);
        }
        self.menu = menu;
        cx.notify();
    }

    fn walk(&mut self, cx: &mut Context<Self>) {
        self.found.clear();
        let Some(root) = self.model.read(cx).current().map(|w| w.root.clone()) else { return };
        self._walk = cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move { workspace_files(&root) }).await;
            this.update(cx, |this, cx| {
                this.found = found;
                cx.notify();
            })
            .ok();
        });
    }

    fn matches(&self, cx: &App) -> Vec<(String, String)> {
        let Some(menu) = &self.menu else { return vec![] };
        let query = menu.query.to_lowercase();
        let wanted = |name: &str| name.to_lowercase().contains(&query);
        if menu.slash {
            let commands = self.model.read(cx).current_chat().map_or(&[][..], |c| &c.commands);
            commands.iter().filter(|c| wanted(&c.name)).take(SHOWN).map(|c| (c.name.clone(), c.description.clone())).collect()
        } else {
            self.found.iter().filter(|path| wanted(path)).take(SHOWN).map(|path| (path.clone(), String::new())).collect()
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.matches(cx).len() as isize;
        let Some(menu) = self.menu.as_mut().filter(|_| count > 0) else { return };
        menu.selected = (menu.selected as isize + by).rem_euclid(count) as usize;
        cx.stop_propagation();
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &self.menu else { return false };
        let Some((name, _)) = self.matches(cx).into_iter().nth(menu.selected) else { return false };
        let (start, slash) = (menu.start, menu.slash);
        let text = if slash { format!("/{name} ") } else { String::new() };
        if !slash && !self.files.iter().any(|f| f.as_os_str() == name.as_str()) {
            self.files.push(name.into());
        }
        self.input.update(cx, |input, cx| {
            let end = input.cursor();
            input.set_selected_range(start..end, cx);
            input.replace(text, window, cx);
            input.focus(window, cx);
        });
        self.menu = None;
        cx.notify();
        true
    }

    fn sync_pickers(&mut self, chat: &ChatInfo, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = pickers(chat);
        if self.pickers.iter().map(|(picker, ..)| picker).eq(wanted.iter()) {
            return;
        }
        self.pickers = wanted
            .into_iter()
            .map(|picker| {
                let selected = picker.choices.iter().position(|c| c.value == picker.current).map(IndexPath::new);
                let state = cx.new(|cx| SelectState::new(picker.choices.clone(), selected, window, cx));
                let option = picker.option.clone();
                let subscription = cx.subscribe(&state, move |this, _, event: &SelectEvent<Vec<Choice>>, cx| {
                    let SelectEvent::Confirm(Some(value)) = event else { return };
                    let m = this.model.read(cx);
                    let Some(workspace) = m.current_chat().map(|c| c.workspace) else { return };
                    m.send(&match &option {
                        None => ToServer::SetMode { workspace, mode: value.clone() },
                        Some(option) => ToServer::SetOption { workspace, option: option.clone(), value: value.clone() },
                    });
                });
                (picker, state, subscription)
            })
            .collect();
    }

    fn attachments(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let chip = |id: String| Attachment::new().id(SharedString::from(id)).with_size(Size::Size(theme::icon_size()));
        let files = self.files.iter().enumerate().map(|(ix, path)| {
            chip(format!("file-{ix}"))
                .media(AttachmentMedia::new().child(Icon::new(IconName::File).size(theme::icon_size())))
                .content(AttachmentContent::new().title(AttachmentTitle::new(path.display().to_string())))
                .on_remove(cx.listener(move |this, _, _, cx| {
                    this.files.remove(ix);
                    cx.notify();
                }))
                .into_any_element()
        });
        let images = self.images.iter().enumerate().map(|(ix, image)| {
            chip(format!("image-{ix}"))
                .media(AttachmentMedia::new().src(image.clone()))
                .on_remove(cx.listener(move |this, _, _, cx| {
                    this.images.remove(ix);
                    cx.notify();
                }))
                .into_any_element()
        });
        files.chain(images).collect()
    }
}

fn trigger(text: &str, cursor: usize) -> Option<Menu> {
    let before = text.get(..cursor)?;
    if let Some(query) = before.strip_prefix('/')
        && !query.contains(char::is_whitespace)
    {
        return Some(Menu { slash: true, start: 0, query: query.into(), selected: 0 });
    }
    let start = before.rfind('@')?;
    let query = &before[start + 1..];
    let word = before[..start].chars().next_back().is_none_or(char::is_whitespace);
    (word && !query.contains(char::is_whitespace)).then(|| Menu { slash: false, start, query: query.into(), selected: 0 })
}

fn workspace_files(root: &Path) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .require_git(false)
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|entry| Some(entry.path().strip_prefix(root).ok()?.to_str()?.to_string()))
        .take(MAX_FILES)
        .collect()
}

fn pickers(chat: &ChatInfo) -> Vec<Picker> {
    let mode = chat.modes.iter().map(|modes| Picker {
        option: None,
        choices: modes.available_modes.iter().map(|m| Choice { value: m.id.to_string(), name: m.name.clone().into() }).collect(),
        current: modes.current_mode_id.to_string(),
    });
    let models = chat.options.iter().filter(|o| o.category == Some(acp::SessionConfigOptionCategory::Model)).filter_map(|o| {
        let acp::SessionConfigKind::Select(select) = &o.kind else { return None };
        let options: Vec<&acp::SessionConfigSelectOption> = match &select.options {
            acp::SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
            acp::SessionConfigSelectOptions::Grouped(groups) => groups.iter().flat_map(|g| &g.options).collect(),
            _ => vec![],
        };
        let choices = options.into_iter().map(|o| Choice { value: o.value.to_string(), name: o.name.clone().into() }).collect();
        Some(Picker { option: Some(o.id.to_string()), choices, current: select.current_value.to_string() })
    });
    mode.chain(models).filter(|p| !p.choices.is_empty()).collect()
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(chat) = self.model.read(cx).current_chat().filter(|c| composes(c)).cloned() else { return div().into_any_element() };
        let placeholder: SharedString = format!("Message {}", chat.agent).into();
        if *self.input.read(cx).presentation().placeholder() != placeholder {
            self.input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        }
        self.sync_pickers(&chat, window, cx);
        let attachments = self.attachments(cx);
        let matches = self.matches(cx);
        let selected = self.menu.as_ref().map_or(0, |m| m.selected);
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.accent);
        let menu = (!matches.is_empty()).then(|| {
            v_flex().absolute().bottom_full().left_4().right_4().mb_1().p_1().rounded(px(8.)).border_1().border_color(border).bg(theme.popover).children(matches.into_iter().enumerate().map(|(ix, (name, detail))| {
                h_flex()
                    .id(SharedString::from(format!("completion-{ix}")))
                    .test_support()
                    .aria_label(name.clone())
                    .aria_selected(ix == selected)
                    .h(px(28.))
                    .px_2()
                    .gap_3()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(ix == selected, |el| el.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(menu) = &mut this.menu {
                            menu.selected = ix;
                        }
                        this.confirm(window, cx);
                    }))
                    .child(div().flex_shrink_0().child(name))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(muted).child(detail))
            }))
        });
        let this = cx.entity().downgrade();
        let input = div()
            .id("composer-input")
            .test_support()
            .tooltip(|window, cx| Tooltip::new("Composer").action(&FocusComposer, None).build(window, cx))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.menu.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(Textarea::new(&self.input).appearance(false).on_paste(move |item, _, cx| {
                let images: Vec<Arc<Image>> = item.entries().iter().filter_map(|entry| if let ClipboardEntry::Image(image) = entry { Some(Arc::new(image.clone())) } else { None }).collect();
                !images.is_empty()
                    && this
                        .update(cx, |this, cx| {
                            this.images.extend(images);
                            cx.notify();
                        })
                        .is_ok()
            }));
        let workspace = chat.workspace;
        let action = if matches!(chat.status, ChatStatus::Working | ChatStatus::Waiting) {
            theme::icon_button("stop", Icon::new(IconName::Square)).tooltip("Stop").on_click(cx.listener(move |this, _, _, cx| this.model.read(cx).send(&ToServer::Cancel { workspace })))
        } else {
            theme::icon_button("send", Icon::new(IconName::ArrowUp)).primary().tooltip_with_action("Send", &Enter { secondary: false, shift: false }, Some("Input")).on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let pickers = self.pickers.iter().map(|(picker, state, _)| {
            let id = picker.option.as_ref().map_or("mode".into(), |option| SharedString::from(format!("option-{option}")));
            Select::new(state).id(id).appearance(false).w(px(140.)).menu_width(px(240.))
        });
        let queued = (chat.queued > 0).then(|| div().text_color(muted).child(format!("{} queued", chat.queued)));
        div()
            .relative()
            .px_4()
            .pb_3()
            .children(menu)
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(border)
                    .bg(theme.popover)
                    .when(!attachments.is_empty(), |el| el.child(AttachmentGroup::new("attachments").children(attachments)))
                    .child(input)
                    .child(h_flex().justify_between().child(h_flex().gap_1().children(pickers)).child(h_flex().gap_3().children(queued).child(action))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::client;
    use pulpo_server::proto::{ChatInfo, ChatStatus, ToServer};
    use serde_json::json;

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    fn chat(status: ChatStatus) -> ChatInfo {
        ChatInfo { workspace: 1, agent: "Claude".into(), status, session: Some("s1".into()), read_only: false, error: None, queued: 0, commands: vec![], modes: None, options: vec![], resume: None }
    }

    fn options() -> WindowOptions {
        WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) })), ..Default::default() }
    }

    fn model(cx: &mut TestAppContext, chat: ChatInfo, root: &Path) -> (Entity<Model>, Arc<Mutex<Vec<ToServer>>>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("composer"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            crate::keys::bind(cx);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws(1, root.to_str().unwrap())], current: Some(1), link: Some(link), connected: true, chats: vec![chat], ..Default::default() }));
        (model, sent)
    }

    fn open(cx: &mut TestAppContext, chat: ChatInfo, root: &Path) -> (AnyWindowHandle, Entity<Composer>, Arc<Mutex<Vec<ToServer>>>) {
        let (model, sent) = self::model(cx, chat, root);
        let (handle, composer) = cx.update(|cx| gpui_kit::open_window(options(), cx, |window, cx| cx.new(|cx| Composer::new(model, window, cx))).unwrap());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("composer-input", cx);
        })
        .unwrap();
        (handle, composer, sent)
    }

    fn prompts(sent: &Mutex<Vec<ToServer>>) -> Vec<ToServer> {
        sent.lock().unwrap().iter().filter(|m| matches!(m, ToServer::Prompt { .. })).cloned().collect()
    }

    fn type_in(cx: &mut TestAppContext, handle: AnyWindowHandle, text: &str) {
        cx.update_window(handle, |_, window, cx| window.input(text, cx)).unwrap();
        cx.run_until_parked();
    }

    fn completions(cx: &mut TestAppContext, handle: AnyWindowHandle) -> Vec<String> {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (0..).map_while(|ix| window.try_find(format!("completion-{ix}")).map(|row| row.label().unwrap_or_default().to_string())).collect()
        })
        .unwrap()
    }

    fn press(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &str) {
        cx.update_window(handle, |_, window, cx| window.press(key, cx)).unwrap();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn enter_sends_and_shift_enter_breaks(cx: &mut TestAppContext) {
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        type_in(cx, handle, "hi");
        press(cx, handle, "shift-enter");
        type_in(cx, handle, "there");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi\nthere".into(), images: vec![], files: vec![] }]);
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent).len(), 1, "the input was cleared and an empty message sends nothing");
    }

    #[gpui_kit::test]
    fn slash_completes_commands(cx: &mut TestAppContext) {
        let commands = vec![serde_json::from_value(json!({"name": "review", "description": "Review the changes"})).unwrap()];
        let (handle, composer, sent) = open(cx, ChatInfo { commands, ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        type_in(cx, handle, "/re");
        assert_eq!(completions(cx, handle), ["review"]);
        press(cx, handle, "enter");
        assert_eq!(composer.read_with(cx, |c, cx| c.input.read(cx).value().to_string()), "/review ");
        assert!(completions(cx, handle).is_empty());
        assert!(prompts(&sent).is_empty());
    }

    #[gpui_kit::test]
    fn at_attaches_a_file(cx: &mut TestAppContext) {
        let root = crate::layout::scratch("composer-files");
        for (path, text) in [("src/main.rs", "fn main() {}"), ("target/x", ""), (".gitignore", "target\n")] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), &root);
        type_in(cx, handle, "@");
        assert_eq!(completions(cx, handle), ["src/main.rs"]);
        type_in(cx, handle, "main");
        assert_eq!(completions(cx, handle), ["src/main.rs"]);
        press(cx, handle, "enter");
        assert!(completions(cx, handle).is_empty());
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: String::new(), images: vec![], files: vec!["src/main.rs".into()] }]);
    }

    #[gpui_kit::test]
    fn pastes_an_image(cx: &mut TestAppContext) {
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, b"png".to_vec()))));
        press(cx, handle, "cmd-v");
        press(cx, handle, "enter");
        let image = pulpo_server::transcript::Image { mime: "image/png".into(), data: pulpo_server::transcript::base64(b"png") };
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: String::new(), images: vec![image], files: vec![] }]);
    }

    #[test]
    fn only_a_word_start_opens_a_menu() {
        let opens = |text: &str| trigger(text, text.len()).map(|m| (m.slash, m.start, m.query));
        assert_eq!(opens("/re"), Some((true, 0, "re".into())));
        assert_eq!(opens("/review now"), None);
        assert_eq!(opens("see @src/ma"), Some((false, 4, "src/ma".into())));
        assert_eq!(opens("me@example"), None);
        assert_eq!(opens("@main done"), None);
    }

    #[gpui_kit::test]
    fn stop_cancels_a_running_turn(cx: &mut TestAppContext) {
        let (handle, _, sent) = open(cx, chat(ChatStatus::Working), Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            assert!(window.try_find("send").is_none());
            window.click("stop", cx);
        })
        .unwrap();
        assert!(sent.lock().unwrap().contains(&ToServer::Cancel { workspace: 1 }));
    }

    #[gpui_kit::test]
    fn pickers_follow_the_agent(cx: &mut TestAppContext) {
        let modes = serde_json::from_value(json!({"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]})).unwrap();
        let model = json!({"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "sonnet", "options": [{"value": "sonnet", "name": "Sonnet"}, {"value": "opus", "name": "Opus"}]});
        let thought = json!({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "low", "options": [{"value": "low", "name": "Low"}]});
        let options = vec![serde_json::from_value(model).unwrap(), serde_json::from_value(thought).unwrap()];
        let (handle, _, sent) = open(cx, ChatInfo { modes: Some(modes), options, ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        for select in ["mode", "option-model"] {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.within(select).click("input", cx);
                window.press("down", cx);
                window.press("enter", cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
        let sent_now = sent.lock().unwrap().clone();
        assert!(sent_now.contains(&ToServer::SetMode { workspace: 1, mode: "plan".into() }), "{sent_now:?}");
        assert!(sent_now.contains(&ToServer::SetOption { workspace: 1, option: "model".into(), value: "opus".into() }), "{sent_now:?}");
        assert!(cx.update_window(handle, |_, window, _| window.try_find("option-effort").is_none()).unwrap());

        let (handle, _, _) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("mode").is_none() && window.try_find("option-model").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn cmd_l_focuses_the_composer(cx: &mut TestAppContext) {
        let (model, sent) = self::model(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model, cx))).unwrap());
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
        press(cx, handle, "cmd-l");
        type_in(cx, handle, "hi");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi".into(), images: vec![], files: vec![] }]);
    }
}
