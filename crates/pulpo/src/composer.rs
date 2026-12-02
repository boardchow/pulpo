use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::attachment::{Attachment, AttachmentContent, AttachmentDescription, AttachmentGroup, AttachmentMedia, AttachmentTitle};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Enter, InlineToken, InlineTokenContext, InputContent, InputEvent, MoveDown, MoveUp, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::ProgressCircle;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardEntry, Context, Div, Entity, ExternalPaths, Focusable as _, Image, ImageFormat, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TestSupportExt as _, TextRun, Window, div, px,
};
use pulpo_server::acp;
use pulpo_server::proto::{ChatInfo, ChatStatus, PullState, ToClient, ToServer};
use pulpo_server::changes::{self, Comment};
use pulpo_server::chats::Note;
use pulpo_server::transcript;

use crate::keys::Stop;
use crate::model::Model;
use crate::theme;

const MAX_FILES: usize = 20_000;
const SHOWN: usize = 8;
const MAX_IMAGE: usize = 5 << 20;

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
    muted: bool,
}

/// The `/` or `@` being completed, from `start` to the cursor.
struct Menu {
    slash: bool,
    start: usize,
    query: String,
    selected: usize,
}

/// A workspace's unsent message; `text` is only set while it is put away.
#[derive(Default)]
struct Draft {
    text: Option<InputContent>,
    files: Vec<PathBuf>,
    images: Vec<Arc<Image>>,
    menu: Option<Menu>,
    found: Vec<(String, String)>,
    walk: Option<Task<()>>,
}

pub struct Composer {
    model: Entity<Model>,
    input: Entity<TextareaState>,
    shown: Option<u64>,
    draft: Draft,
    drafts: HashMap<u64, Draft>,
    pickers: Vec<(Picker, Entity<SelectState<Vec<Choice>>>, Subscription)>,
    _subscriptions: [Subscription; 2],
}

pub fn composes(chat: &ChatInfo) -> bool {
    !chat.read_only && chat.status != ChatStatus::Failed
}

fn image_format(path: &Path) -> Option<ImageFormat> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// The images among pasted or dropped entries, warning about those too large; None when nothing was an image.
pub fn images(entries: &[ClipboardEntry], window: &mut Window, cx: &mut App) -> Option<Vec<Arc<Image>>> {
    let mut large_files = 0;
    let (images, too_large): (Vec<Arc<Image>>, Vec<_>) = entries
        .iter()
        .flat_map(|entry| match entry {
            ClipboardEntry::Image(image) => vec![image.clone()],
            ClipboardEntry::ExternalPaths(paths) => paths
                .paths()
                .iter()
                .filter_map(|path| {
                    let format = image_format(path)?;
                    if std::fs::metadata(path).ok()?.len() > MAX_IMAGE as u64 {
                        large_files += 1;
                        return None;
                    }
                    Some(Image::from_bytes(format, std::fs::read(path).ok()?))
                })
                .collect(),
            _ => vec![],
        })
        .filter(|image| matches!(image.format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp))
        .map(Arc::new)
        .partition(|image| image.bytes.len() <= MAX_IMAGE);
    let refused = too_large.len() + large_files;
    if refused > 0 {
        window.push_notification(Notification::warning("Image too large: 5 MB at most."), cx);
    }
    (!images.is_empty() || refused > 0).then_some(images)
}

pub fn note_title(note: &Note) -> String {
    if note.text.is_empty() { format!("{} image{}", note.images.len(), if note.images.len() == 1 { "" } else { "s" }) } else { note.text.clone() }
}

fn busy(chat: &ChatInfo) -> bool {
    matches!(chat.status, ChatStatus::Working | ChatStatus::Waiting)
}

impl Composer {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true));
        let _subscriptions = [
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    if !this.confirm(window, cx) {
                        this.send(window, cx);
                    }
                }
                InputEvent::Change => {
                    this.complete(cx);
                    this.tokenize_command(cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&model, window, |this, _, message: &ToClient, window, cx| {
                if let ToClient::Unqueued { workspace, text, files, images } = message {
                    this.append(*workspace, text, files, images, window, cx);
                }
            }),
        ];
        Self { model, input, shown: None, draft: Draft::default(), drafts: HashMap::new(), pickers: vec![], _subscriptions }
    }

    fn append(&mut self, workspace: u64, text: &str, files: &[PathBuf], images: &[transcript::Image], window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown == Some(workspace);
        let draft = if shown { &mut self.draft } else { self.drafts.entry(workspace).or_default() };
        for file in files {
            if !draft.files.contains(file) {
                draft.files.push(file.clone());
            }
        }
        draft.images.extend(images.iter().filter_map(crate::chat_view::decode));
        if shown {
            self.input.update(cx, |input, cx| {
                let content = appended(input.content(), text);
                let end = content.text().len();
                input.set_value(content, window, cx);
                input.set_selected_range(end..end, cx);
                input.focus(window, cx);
            });
        } else {
            draft.text = Some(appended(draft.text.take().unwrap_or_else(|| "".into()), text));
        }
        cx.notify();
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).current_chat().is_some_and(composes) {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Workspace ids are reused: a deleted workspace's draft goes with it.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let current = m.current;
        let listed = |ws: &u64| m.workspaces.iter().any(|w| w.id == *ws);
        self.drafts.retain(|ws, _| listed(ws));
        if current == self.shown {
            return;
        }
        let draft = current.and_then(|ws| self.drafts.remove(&ws)).unwrap_or_default();
        let mut old = std::mem::replace(&mut self.draft, draft);
        old.text = Some(self.input.read(cx).content());
        if let Some(ws) = self.shown.filter(listed) {
            self.drafts.insert(ws, old);
        }
        self.shown = current;
        let text = self.draft.text.take().unwrap_or_else(|| "".into());
        self.input.update(cx, |input, cx| {
            let end = text.text().len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
    }

    fn attach(&mut self, entries: &[ClipboardEntry], window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(images) = images(entries, window, cx) else { return false };
        self.draft.images.extend(images);
        cx.notify();
        true
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        let comments = self.comments(cx).to_vec();
        let notes: Vec<Note> = self.notes(cx).cloned().collect();
        let draft = &mut self.draft;
        if text.trim().is_empty() && draft.files.is_empty() && draft.images.is_empty() && comments.is_empty() && notes.is_empty() {
            return;
        }
        let m = self.model.read(cx);
        let Some(workspace) = m.current_chat().map(|c| c.workspace).filter(|ws| self.shown == Some(*ws) && m.link.is_some()) else { return };
        let attached: Vec<Arc<Image>> = draft.images.drain(..).collect();
        let images = notes.iter().flat_map(|note| note.images.iter().cloned()).chain(attached.iter().map(|image| crate::chat_view::encode(image))).collect();
        let (typed, comments_text) = (text.trim_end().to_string(), changes::message(&comments));
        let notes_text = notes.iter().map(|note| note.text.as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n");
        // A /command only works at the start of the prompt.
        let parts = if typed.starts_with('/') { [typed, comments_text, notes_text] } else { [comments_text, notes_text, typed] };
        let text = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
        m.send(&ToServer::Prompt { workspace, text, images, files: std::mem::take(&mut draft.files) });
        if !comments.is_empty() {
            m.send(&ToServer::Comments { workspace, list: vec![] });
        }
        attached.into_iter().for_each(|image| image.remove_asset(cx));
        if !notes.is_empty() {
            self.change_notes(workspace, |notes| notes.retain(|note| !note.in_prompt), window, cx);
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn remove_comment(&self, id: u64, cx: &App) {
        if let Some(workspace) = self.shown {
            self.model.read(cx).send(&ToServer::Comments { workspace, list: self.comments(cx).iter().filter(|c| c.id != id).cloned().collect() });
        }
    }

    fn notes<'a>(&self, cx: &'a App) -> impl Iterator<Item = &'a Note> {
        self.shown.and_then(|ws| self.model.read(cx).notes.get(&ws)).into_iter().flatten().filter(|note| note.in_prompt)
    }

    fn change_notes(&self, workspace: u64, change: impl FnOnce(&mut Vec<Note>), window: &mut Window, cx: &mut App) {
        if let Err(e) = self.model.update(cx, |m, cx| m.change_notes(workspace, change, cx)) {
            window.push_notification(Notification::error(format!("The notes can't be saved: {e}")), cx);
        }
    }

    fn comments<'a>(&self, cx: &'a App) -> &'a [Comment] {
        self.shown.and_then(|ws| self.model.read(cx).comments.get(&ws)).map_or(&[], Vec::as_slice)
    }

    fn complete(&mut self, cx: &mut Context<Self>) {
        let menu = self.trigger(cx);
        if menu.as_ref().is_some_and(|m| !m.slash) && !self.draft.menu.as_ref().is_some_and(|m| !m.slash) {
            self.walk(cx);
        }
        self.draft.menu = menu;
        cx.notify();
    }

    fn trigger(&self, cx: &App) -> Option<Menu> {
        let input = self.input.read(cx);
        trigger(&input.value(), input.cursor())
    }

    /// Whether the open list still completes the text at the cursor, which can move without a change.
    fn menu_holds(&mut self, cx: &mut Context<Self>) -> bool {
        let now = self.trigger(cx);
        match (&mut self.draft.menu, now) {
            (Some(menu), Some(now)) if (menu.start, menu.slash) == (now.start, now.slash) => {
                if menu.query != now.query {
                    (menu.query, menu.selected) = (now.query, 0);
                }
                true
            }
            (menu, _) => {
                if menu.take().is_some() {
                    cx.notify();
                }
                false
            }
        }
    }

    fn walk(&mut self, cx: &mut Context<Self>) {
        self.draft.found.clear();
        let m = self.model.read(cx);
        let Some((workspace, root)) = m.current().filter(|w| self.shown == Some(w.id)).map(|w| (w.id, w.root.clone())) else { return };
        self.draft.walk = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move { workspace_files(&root).into_iter().map(|path| (path.to_lowercase(), path)).collect() }).await;
            this.update(cx, |this, cx| {
                let draft = if this.shown == Some(workspace) { Some(&mut this.draft) } else { this.drafts.get_mut(&workspace) };
                if let Some(draft) = draft {
                    draft.found = found;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn matches(&self, cx: &App) -> Vec<(String, String)> {
        let Some(menu) = &self.draft.menu else { return vec![] };
        let query = menu.query.to_lowercase();
        if menu.slash {
            let commands = self.model.read(cx).current_chat().map_or(&[][..], |c| &c.commands);
            commands.iter().filter(|c| c.name.to_lowercase().contains(&query)).take(SHOWN).map(|c| (c.name.clone(), c.description.clone())).collect()
        } else {
            self.draft.found.iter().filter(|(lower, _)| lower.contains(&query)).take(SHOWN).map(|(_, path)| (path.clone(), String::new())).collect()
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if !self.menu_holds(cx) {
            return;
        }
        let count = self.matches(cx).len() as isize;
        let Some(menu) = self.draft.menu.as_mut().filter(|_| count > 0) else { return };
        menu.selected = (menu.selected as isize + by).rem_euclid(count) as usize;
        cx.stop_propagation();
        cx.notify();
    }

    /// A leading `/command` the agent offers becomes a token once its word ends, typed or picked.
    fn tokenize_command(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.model.read(cx).current_chat() else { return };
        let input = self.input.read(cx);
        let text = input.value();
        let Some(name) = text.strip_prefix('/').and_then(|rest| rest.split_once(char::is_whitespace)).map(|(name, _)| name.to_string()) else { return };
        if input.tokens().iter().any(|t| t.range().start == 0) || !chat.commands.iter().any(|c| c.name == name) {
            return;
        }
        let Ok(content) = InputContent::new(text.clone()).with_token(0..name.len() + 1, InlineToken::new(name.clone(), format!("/{name}"))) else { return };
        self.input.update(cx, |input, cx| {
            let _ = input.set_tokens(content, cx);
        });
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.menu_holds(cx) {
            return false;
        }
        let Some(menu) = &self.draft.menu else { return false };
        let Some((name, _)) = self.matches(cx).into_iter().nth(menu.selected) else { return false };
        let (start, slash) = (menu.start, menu.slash);
        if !slash && !self.draft.files.iter().any(|f| f.as_os_str() == name.as_str()) {
            self.draft.files.push(name.clone().into());
        }
        self.input.update(cx, |input, cx| {
            let end = input.cursor();
            let token = InlineToken::new(name.clone(), format!("/{name}"));
            if slash && input.replace_range_with_token(start..end, token, window, cx).is_ok() {
                input.insert(" ", window, cx);
            } else {
                input.set_selected_range(start..end, cx);
                input.replace(if slash { format!("/{name} ") } else { String::new() }, window, cx);
            }
            input.focus(window, cx);
        });
        self.draft.menu = None;
        cx.notify();
        true
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.draft.menu.take().is_some() {
            cx.notify();
            return;
        }
        let m = self.model.read(cx);
        match m.current_chat().filter(|c| busy(c)) {
            Some(chat) => m.send(&ToServer::Cancel { workspace: chat.workspace }),
            None => cx.propagate(),
        }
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
        let files = self.draft.files.iter().enumerate().map(|(ix, path)| {
            chip(format!("file-{ix}"))
                .media(AttachmentMedia::new().child(Icon::new(IconName::File).size(theme::icon_size())))
                .content(AttachmentContent::new().title(AttachmentTitle::new(path.display().to_string())))
                .on_remove(cx.listener(move |this, _, _, cx| {
                    this.draft.files.remove(ix);
                    cx.notify();
                }))
                .into_any_element()
        });
        let images = self.draft.images.iter().enumerate().map(|(ix, image)| {
            chip(format!("image-{ix}"))
                .media(AttachmentMedia::new().src(image.clone()))
                .on_remove(cx.listener(move |this, _, _, cx| {
                    this.draft.images.remove(ix).remove_asset(cx);
                    cx.notify();
                }))
                .into_any_element()
        });
        let comments = self.comments(cx).iter().map(|comment| {
            let id = comment.id;
            let lines = if comment.first == comment.last { format!("{}:{}", comment.path, comment.first) } else { format!("{}:{}-{}", comment.path, comment.first, comment.last) };
            let lines = match &comment.commit {
                Some(sha) => format!("{lines} in {sha}"),
                None => lines,
            };
            chip(format!("comment-{id}"))
                .media(AttachmentMedia::new().child(Icon::new(LucideIcon::MessageSquare).size(theme::icon_size())))
                .content(AttachmentContent::new().title(AttachmentTitle::new(comment.text.clone())).description(AttachmentDescription::new(lines)))
                .on_remove(cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)))
                .into_any_element()
        });
        let notes = self.notes(cx).map(|note| {
            let (id, workspace) = (note.id, self.shown);
            chip(format!("note-{id}"))
                .media(AttachmentMedia::new().child(Icon::new(LucideIcon::NotebookPen).size(theme::icon_size())))
                .content(AttachmentContent::new().title(AttachmentTitle::new(note_title(note))).description(AttachmentDescription::new("Note")))
                .on_remove(cx.listener(move |this, _, window, cx| {
                    if let Some(workspace) = workspace {
                        this.change_notes(workspace, |notes| notes.iter_mut().filter(|n| n.id == id).for_each(|n| n.in_prompt = false), window, cx);
                    }
                }))
                .into_any_element()
        });
        let notes: Vec<AnyElement> = notes.collect();
        comments.chain(notes).chain(files).chain(images).collect()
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

fn appended(content: InputContent, text: &str) -> InputContent {
    let joined = match content.text().as_ref() {
        "" => text.to_string(),
        old if text.is_empty() => old.to_string(),
        old => format!("{old}\n{text}"),
    };
    content.tokens().iter().try_fold(InputContent::new(joined.clone()), |joined, span| joined.with_token(span.range(), span.token().clone())).unwrap_or_else(|_| joined.into())
}

fn workspace_files(root: &Path) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .require_git(false)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(|a, b| a.cmp(b))
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|entry| Some(entry.path().strip_prefix(root).ok()?.to_str()?.to_string()))
        .take(MAX_FILES)
        .collect()
}

fn command_token(token: &InlineTokenContext, _: &mut Window, cx: &mut App) -> Div {
    div().text_size(theme::text()).line_height(token.line_height()).text_color(theme::working()).when(token.is_selected(), |el| el.bg(cx.theme().selection)).child(token.token().label().clone())
}

const SEND: gpui_kit::Pixels = px(28.);
/// The dropdown's padding around its label.
const PICKER_CHROME: gpui_kit::Pixels = px(20.);
const FOOTER_GAP: gpui_kit::Pixels = px(12.);

fn tokens(n: u64) -> String {
    let (value, unit) = match n {
        1_000_000.. => (n as f64 / 1e6, "M"),
        1_000.. => (n as f64 / 1e3, "K"),
        _ => return n.to_string(),
    };
    format!("{}{unit}", (value * 10.).round() / 10.)
}

fn text_width(text: &SharedString, window: &mut Window, cx: &App) -> gpui_kit::Pixels {
    let run = TextRun { len: text.len(), font: gpui_kit::font(cx.theme().font_family.clone()), color: Default::default(), background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(text.clone(), theme::text(), &[run], None).width
}

fn pickers(chat: &ChatInfo) -> Vec<Picker> {
    let mode = chat.modes.iter().map(|modes| Picker {
        option: None,
        choices: modes.available_modes.iter().map(|m| Choice { value: m.id.to_string(), name: m.name.clone().into() }).collect(),
        current: modes.current_mode_id.to_string(),
        muted: false,
    });
    let category = |o: &&acp::SessionConfigOption, c: acp::SessionConfigOptionCategory| o.category.as_ref() == Some(&c);
    let models = chat.options.iter().filter(|o| category(o, acp::SessionConfigOptionCategory::Model));
    let efforts = chat.options.iter().filter(|o| category(o, acp::SessionConfigOptionCategory::ThoughtLevel));
    let options = models.chain(efforts).filter_map(|o| {
        let acp::SessionConfigKind::Select(select) = &o.kind else { return None };
        let options: Vec<&acp::SessionConfigSelectOption> = match &select.options {
            acp::SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
            acp::SessionConfigSelectOptions::Grouped(groups) => groups.iter().flat_map(|g| &g.options).collect(),
            _ => vec![],
        };
        let choices = options.into_iter().map(|o| Choice { value: o.value.to_string(), name: o.name.clone().into() }).collect();
        let muted = category(&o, acp::SessionConfigOptionCategory::ThoughtLevel);
        Some(Picker { option: Some(o.id.to_string()), choices, current: select.current_value.to_string(), muted })
    });
    options.chain(mode).filter(|p| !p.choices.is_empty()).collect()
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow(window, cx);
        let Some(chat) = self.model.read(cx).current_chat().filter(|c| composes(c)).cloned() else { return div().into_any_element() };
        let placeholder: SharedString = format!("Message {}", chat.agent).into();
        if *self.input.read(cx).presentation().placeholder() != placeholder {
            self.input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        }
        self.sync_pickers(&chat, window, cx);
        let attachments = self.attachments(cx);
        let matches = self.matches(cx);
        let selected = self.draft.menu.as_ref().map_or(0, |m| m.selected);
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.accent);
        let menu = (!matches.is_empty()).then(|| {
            v_flex().absolute().bottom_full().left_0().right_0().mb_1().p_1().rounded(px(8.)).border_1().border_color(border).bg(theme.popover).children(matches.into_iter().enumerate().map(|(ix, (name, detail))| {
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
                        if let Some(menu) = &mut this.draft.menu {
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
            .px_3()
            .pt_3()
            .pb_2()
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus(window, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .child(Textarea::new(&self.input).appearance(false).cursor_text().token(command_token).on_paste(move |item, window, cx| this.update(cx, |this, cx| this.attach(item.entries(), window, cx)).unwrap_or(false)));
        let workspace = chat.workspace;
        let action = if busy(&chat) {
            Button::new("stop")
                .primary()
                .cursor_pointer()
                .size(SEND)
                .rounded_full()
                .child(div().size(px(10.)).rounded(px(2.)).bg(theme.button_primary_foreground))
                .tooltip_with_action("Stop", &Stop, Some("Composer"))
                .on_click(cx.listener(move |this, _, _, cx| this.model.read(cx).send(&ToServer::Cancel { workspace })))
        } else {
            theme::icon_button("send", Icon::new(IconName::ArrowUp)).primary().size(SEND).rounded_full().tooltip_with_action("Send", &Enter { secondary: false, shift: false }, Some("Input")).on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let pickers: Vec<_> = self
            .pickers
            .iter()
            .enumerate()
            .map(|(ix, (picker, state, _))| {
                let id = picker.option.as_ref().map_or("mode".into(), |option| SharedString::from(format!("option-{option}")));
                let title = picker.choices.iter().find(|c| c.value == picker.current).map_or(SharedString::default(), |c| c.name.clone());
                Select::new(state)
                    .id(id)
                    .appearance(false)
                    .icon(Icon::empty())
                    .cursor_pointer()
                    .disabled(chat.status == ChatStatus::Starting)
                    .px_0()
                    .when(ix > 0, |el| el.ml(FOOTER_GAP - PICKER_CHROME))
                    .when(picker.muted, |el| el.text_color(muted))
                    .w(text_width(&title, window, cx) + PICKER_CHROME)
                    .menu_width(px(240.))
            })
            .collect();
        let (label, filled): (SharedString, f32) = match chat.usage.as_ref().filter(|u| u.size > 0) {
            Some(u) => (format!("Context {} / {} ({}%)", tokens(u.used), tokens(u.size), (u.used * 100 + u.size / 2) / u.size).into(), u.used as f32 * 100. / u.size as f32),
            None => ("Context 0%".into(), 0.),
        };
        let context = div()
            .id("context")
            .test_support()
            .aria_label(label.clone())
            .flex()
            .items_center()
            .when(!self.pickers.is_empty(), |el| el.ml(FOOTER_GAP - PICKER_CHROME))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .child(ProgressCircle::new("context-ring").value(filled).size(theme::icon_size()));
        let watch = self.model.read(cx).pull(workspace).filter(|p| matches!(p.state, PullState::Open | PullState::Draft)).map(|pull| {
            let (on, tip): (bool, SharedString) = (pull.watching, format!("Send #{}'s comments and failing checks to the agent", pull.number).into());
            let (model, toggle) = (self.model.clone(), cx.listener(move |this, _, _, cx| this.model.read(cx).send(&ToServer::WatchPull { workspace, on: !on })));
            h_flex()
                .ml(FOOTER_GAP)
                .gap_1p5()
                .text_size(theme::text())
                .text_color(theme.foreground)
                .child(div().id("watch-pull-label").cursor_pointer().on_click(toggle).child("Watch PR"))
                .child(Switch::new("watch-pull").xsmall().checked(on).accessibility_label("Watch PR").tooltip(tip).cursor_pointer().on_click(move |on, _, cx| model.read(cx).send(&ToServer::WatchPull { workspace, on: *on })))
        });
        let background = (!chat.tasks.is_empty()).then(|| {
            let (label, tip): (SharedString, SharedString) = (format!("{} in background", chat.tasks.len()).into(), chat.tasks.join("\n").into());
            div()
                .id("background")
                .test_support()
                .aria_label(label.clone())
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(theme::text())
                .text_color(theme::working())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(div().size(px(6.)).rounded_full().bg(theme::working()))
                .child(label)
        });
        div()
            .key_context("Composer")
            .on_action(cx.listener(|this, _: &Stop, _, cx| this.stop(cx)))
            .relative()
            .pb_3()
            .children(menu)
            .child(
                v_flex()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(border)
                    .map(|el| theme::focus_outline(el, self.input.focus_handle(cx).is_focused(window), window, cx))
                    .drag_over::<ExternalPaths>(|style, _, _, cx| style.border_color(cx.theme().ring))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.attach(&[ClipboardEntry::ExternalPaths(paths.clone())], window, cx);
                    }))
                    .bg(theme.popover)
                    .when(!attachments.is_empty(), |el| el.child(div().px_3().pt_3().child(AttachmentGroup::new("attachments").children(attachments))))
                    .child(input)
                    .child(h_flex().px_3().pb_3().justify_between().child(h_flex().pl_2().children(pickers).child(context).children(watch)).child(h_flex().gap(FOOTER_GAP).children(background).child(action))),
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
    use pulpo_server::proto::{ChatInfo, ChatStatus, PullInfo, PullState, ToClient, ToServer};
    use serde_json::json;

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    fn chat(status: ChatStatus) -> ChatInfo {
        ChatInfo { workspace: 1, agent: "Claude".into(), status, session: Some("s1".into()), read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] }
    }

    fn options() -> WindowOptions {
        WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) })), ..Default::default() }
    }

    fn model(cx: &mut TestAppContext, chats: Vec<ChatInfo>, root: &Path) -> (Entity<Model>, Arc<Mutex<Vec<ToServer>>>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("composer"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            crate::keys::bind(cx);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws(1, root.to_str().unwrap()), ws(2, root.to_str().unwrap())], current: Some(1), link: Some(link), connected: true, chats, ..Default::default() }));
        (model, sent)
    }

    fn open(cx: &mut TestAppContext, chat: ChatInfo, root: &Path) -> (AnyWindowHandle, Entity<Composer>, Arc<Mutex<Vec<ToServer>>>) {
        open_all(cx, vec![chat], root)
    }

    fn open_all(cx: &mut TestAppContext, chats: Vec<ChatInfo>, root: &Path) -> (AnyWindowHandle, Entity<Composer>, Arc<Mutex<Vec<ToServer>>>) {
        let (model, sent) = self::model(cx, chats, root);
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
    fn the_switch_watches_an_open_pull_request_only(cx: &mut TestAppContext) {
        let (handle, composer, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let set = |cx: &mut TestAppContext, pull: PullInfo| cx.update(|cx| composer.read(cx).model.clone().update(cx, |m, _| m.pulls = vec![pull]));
        set(cx, crate::model::tests::pull(1, 12));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("watch-pull", cx);
        })
        .unwrap();
        assert!(sent.lock().unwrap().contains(&ToServer::WatchPull { workspace: 1, on: false }));
        set(cx, PullInfo { state: PullState::Merged, ..crate::model::tests::pull(1, 12) });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("watch-pull").is_none());
        })
        .unwrap();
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
    fn a_typed_known_command_becomes_a_token(cx: &mut TestAppContext) {
        let commands = vec![serde_json::from_value(json!({"name": "review", "description": "Review the changes"})).unwrap()];
        let (handle, composer, _) = open_all(cx, vec![ChatInfo { commands, ..chat(ChatStatus::Quiet) }], Path::new("/a"));
        let tokens = |cx: &mut TestAppContext| composer.read_with(cx, |c, cx| c.input.read(cx).tokens().iter().map(|t| t.token().text().to_string()).collect::<Vec<_>>());
        type_in(cx, handle, "/review");
        assert!(tokens(cx).is_empty(), "not until the word ends");
        type_in(cx, handle, " now");
        assert_eq!(tokens(cx), ["/review"]);
        type_in(cx, handle, "\n/unknown x");
        assert_eq!(tokens(cx), ["/review"], "only a known command at the start");
    }

    #[gpui_kit::test]
    fn slash_completes_commands_as_tokens_sent_as_text(cx: &mut TestAppContext) {
        let commands = vec![serde_json::from_value(json!({"name": "review", "description": "Review the changes"})).unwrap()];
        let (handle, composer, sent) = open_all(cx, vec![ChatInfo { commands, ..chat(ChatStatus::Quiet) }, ChatInfo { workspace: 2, ..chat(ChatStatus::Quiet) }], Path::new("/a"));
        type_in(cx, handle, "/re");
        assert_eq!(completions(cx, handle), ["review"]);
        press(cx, handle, "enter");
        let tokens = |cx: &mut TestAppContext| composer.read_with(cx, |c, cx| c.input.read(cx).tokens().iter().map(|t| t.token().text().to_string()).collect::<Vec<_>>());
        assert_eq!((text(cx, &composer), tokens(cx)), ("/review ".into(), vec!["/review".to_string()]));
        assert!(completions(cx, handle).is_empty());
        assert!(prompts(&sent).is_empty());
        switch(cx, handle, &composer, 2);
        switch(cx, handle, &composer, 1);
        assert_eq!(tokens(cx), ["/review"], "the token survives a workspace switch");
        type_in(cx, handle, "now");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "/review now".into(), images: vec![], files: vec![] }]);
    }

    #[gpui_kit::test]
    fn at_attaches_a_file(cx: &mut TestAppContext) {
        let root = crate::layout::scratch("composer-files");
        for (path, text) in [("src/main.rs", "fn main() {}"), ("target/x", ""), (".gitignore", "target\n"), (".git/HEAD", "")] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), &root);
        type_in(cx, handle, "@");
        assert_eq!(completions(cx, handle), [".gitignore", "src/main.rs"]);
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

    #[gpui_kit::test]
    fn drops_an_image_file(cx: &mut TestAppContext) {
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let dir = crate::layout::scratch("drop");
        for name in ["shot.PNG", "notes.txt"] {
            std::fs::write(dir.join(name), b"png").unwrap();
        }
        cx.update_window(handle, |_, window, cx| {
            let position = window.find("composer-input").bounds().center();
            let paths = gpui_kit::ExternalPaths([dir.join("shot.PNG"), dir.join("notes.txt")].into_iter().collect());
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Entered { position, paths }), cx);
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Submit { position }), cx);
        })
        .unwrap();
        press(cx, handle, "enter");
        let image = pulpo_server::transcript::Image { mime: "image/png".into(), data: pulpo_server::transcript::base64(b"png") };
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: String::new(), images: vec![image], files: vec![] }]);
    }

    #[gpui_kit::test]
    fn refuses_a_dropped_image_over_5_mb_without_reading_it(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let path = crate::layout::scratch("drop-large").join("big.png");
        std::fs::File::create(&path).unwrap().set_len(6 << 20).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        cx.update_window(handle, |_, window, cx| {
            let position = window.find("composer-input").bounds().center();
            let paths = gpui_kit::ExternalPaths([path.clone()].into_iter().collect());
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Entered { position, paths }), cx);
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Submit { position }), cx);
        })
        .unwrap();
        type_in(cx, handle, "hi");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi".into(), images: vec![], files: vec![] }]);
        assert_eq!(cx.update_window(handle, |_, window, cx| gpui_kit::component::WindowExt::notifications(window, cx).len()).unwrap(), 1);
    }

    #[gpui_kit::test]
    fn refuses_an_image_over_5_mb(cx: &mut TestAppContext) {
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, vec![0; 6 << 20]))));
        press(cx, handle, "cmd-v");
        type_in(cx, handle, "hi");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi".into(), images: vec![], files: vec![] }]);
        assert_eq!(cx.update_window(handle, |_, window, cx| gpui_kit::component::WindowExt::notifications(window, cx).len()).unwrap(), 1);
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
        let thought = json!({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "low", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]});
        let options = vec![serde_json::from_value(model).unwrap(), serde_json::from_value(thought).unwrap()];
        let (handle, _, sent) = open(cx, ChatInfo { modes: Some(modes), options, ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        for select in ["mode", "option-model", "option-effort"] {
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
        assert!(sent_now.contains(&ToServer::SetOption { workspace: 1, option: "effort".into(), value: "high".into() }), "{sent_now:?}");

        let (handle, _, _) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("mode").is_none() && window.try_find("option-model").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pickers_wait_for_the_agent_to_start(cx: &mut TestAppContext) {
        let modes = serde_json::from_value(json!({"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]})).unwrap();
        let (handle, _, sent) = open(cx, ChatInfo { modes: Some(modes), ..chat(ChatStatus::Starting) }, Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("mode").click("input", cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::SetMode { .. })));
    }

    #[gpui_kit::test]
    fn the_footer_reads_model_effort_mode_context_watch_then_background_by_send(cx: &mut TestAppContext) {
        let modes = serde_json::from_value(json!({"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]})).unwrap();
        let model = json!({"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opus", "options": [{"value": "opus", "name": "Opus"}]});
        let thought = json!({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "high", "options": [{"value": "high", "name": "High"}]});
        let options = vec![serde_json::from_value(model).unwrap(), serde_json::from_value(thought).unwrap()];
        let tasks = vec!["Build the app".into(), "Watch the tests".into()];
        let (handle, composer, _) = open(cx, ChatInfo { modes: Some(modes), options, tasks, ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        cx.update(|cx| composer.read(cx).model.clone().update(cx, |m, _| m.pulls = vec![crate::model::tests::pull(1, 12)]));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let order = ["option-model", "option-effort", "mode", "context", "watch-pull", "background", "send"].map(|id| window.find(id).bounds().origin.x);
            assert!(order.is_sorted_by(|a, b| a < b), "{order:?}");
            assert_eq!(window.find("background").label(), Some("2 in background"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn shows_how_full_the_context_is(cx: &mut TestAppContext) {
        let usage = serde_json::from_value(json!({"used": 195_600, "size": 1_000_000})).unwrap();
        let (handle, _, _) = open(cx, ChatInfo { usage: Some(usage), ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("context").label(), Some("Context 195.6K / 1M (20%)"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn shows_an_empty_context_before_the_first_message(cx: &mut TestAppContext) {
        let (handle, _, _) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("context").label(), Some("Context 0%"));
            assert!(window.try_find("background").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn cmd_l_focuses_the_composer(cx: &mut TestAppContext) {
        let (model, sent) = self::model(cx, vec![chat(ChatStatus::Quiet)], Path::new("/a"));
        crate::layout::save(&crate::layout::Layout { panel: crate::layout::Panel::Expanded, ..Default::default() });
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model, cx))).unwrap());
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
        press(cx, handle, "cmd-l");
        type_in(cx, handle, "hi");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi".into(), images: vec![], files: vec![] }]);
        assert_eq!(crate::layout::load().panel, crate::layout::Panel::Shown, "the expanded panel gives way to the chat");
    }

    #[gpui_kit::test]
    fn a_click_on_the_composers_edge_focuses_the_prompt(cx: &mut TestAppContext) {
        let (handle, composer, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let corner = window.find("composer-input").bounds().origin + gpui_kit::point(px(4.), px(4.));
            window.drag(corner, corner, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, cx| gpui_kit::Focusable::focus_handle(&composer.read(cx).input, cx).is_focused(window)).unwrap());
        type_in(cx, handle, "hi");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "hi".into(), images: vec![], files: vec![] }]);
    }

    #[gpui_kit::test]
    fn cmd_shift_e_restores_the_panel_it_expanded_from_the_composer(cx: &mut TestAppContext) {
        let (model, _) = self::model(cx, vec![chat(ChatStatus::Quiet)], Path::new("/a"));
        crate::layout::save(&crate::layout::Layout::default());
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model, cx))).unwrap());
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
        press(cx, handle, "cmd-l");
        press(cx, handle, "cmd-shift-e");
        assert_eq!(crate::layout::load().panel, crate::layout::Panel::Expanded);
        press(cx, handle, "cmd-shift-e");
        assert_eq!(crate::layout::load().panel, crate::layout::Panel::Shown);
    }

    fn text(cx: &mut TestAppContext, composer: &Entity<Composer>) -> String {
        composer.read_with(cx, |c, cx| c.input.read(cx).value().to_string())
    }

    #[gpui_kit::test]
    fn comments_ride_along_with_the_prompt_and_leave_with_it(cx: &mut TestAppContext) {
        let (handle, composer, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let comment = |id, text: &str| Comment { id, path: "a.txt".into(), deleted: false, first: id as usize, last: id as usize, text: text.into(), code: vec!["x".into()], outdated: false, commit: None };
        let set = |cx: &mut TestAppContext, list: Vec<Comment>| {
            composer.update(cx, |c, cx| c.model.update(cx, |m, cx| {
                m.comments.insert(1, list);
                cx.notify();
            }));
            cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        };
        set(cx, vec![comment(1, "Rename this"), comment(2, "Drop this one")]);
        assert!(cx.update_window(handle, |_, window, _| window.try_find((gpui_kit::ElementId::from("comment-2"), "remove")).is_some()).unwrap());
        composer.read_with(cx, |c, cx| c.remove_comment(2, cx));
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Comments { workspace: 1, list: vec![comment(1, "Rename this")] }), "removing a card removes the comment");
        set(cx, vec![comment(1, "Rename this")]);
        type_in(cx, handle, "Please fix");
        press(cx, handle, "enter");
        let text = format!("{}\n\nPlease fix", changes::message(&[comment(1, "Rename this")]));
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text, images: vec![], files: vec![] }]);
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Comments { workspace: 1, list: vec![] }), "sent comments leave the changes");
        set(cx, vec![comment(3, "Alone")]);
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent).len(), 2, "comments alone can be sent");
        set(cx, vec![comment(4, "Look here")]);
        type_in(cx, handle, "/review");
        press(cx, handle, "enter");
        let text = format!("/review\n\n{}", changes::message(&[comment(4, "Look here")]));
        assert_eq!(prompts(&sent).last(), Some(&ToServer::Prompt { workspace: 1, text, images: vec![], files: vec![] }), "a command stays first");
    }

    #[gpui_kit::test]
    fn notes_ride_along_with_the_prompt_and_leave_the_list(cx: &mut TestAppContext) {
        let (handle, composer, sent) = open(cx, chat(ChatStatus::Quiet), Path::new("/a"));
        let note = |id, text: &str, in_prompt| Note { id, text: text.into(), images: Default::default(), in_prompt };
        composer.update(cx, |c, cx| c.model.update(cx, |m, cx| m.change_notes(1, |notes| *notes = vec![note(1, "Add a placeholder", true), note(2, "Later", false), note(3, "Not this one", true)], cx).unwrap()));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let at = window.try_find((gpui_kit::ElementId::from("note-3"), "remove")).unwrap().bounds().center();
            window.drag(at, at, cx);
        })
        .unwrap();
        type_in(cx, handle, "Please");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "Add a placeholder\n\nPlease".into(), images: vec![], files: vec![] }]);
        assert_eq!(pulpo_server::chats::notes(1).unwrap(), [note(2, "Later", false), note(3, "Not this one", false)], "a sent note leaves the list");
    }

    fn switch(cx: &mut TestAppContext, handle: AnyWindowHandle, composer: &Entity<Composer>, ws: u64) {
        composer.update(cx, |c, cx| c.model.update(cx, |m, cx| {
            m.current = Some(ws);
            cx.notify();
        }));
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    #[gpui_kit::test]
    fn a_moved_cursor_closes_the_list_instead_of_eating_text(cx: &mut TestAppContext) {
        let root = crate::layout::scratch("composer-moved");
        std::fs::write(root.join("main.rs"), "").unwrap();
        let (handle, _, sent) = open(cx, chat(ChatStatus::Quiet), &root);
        type_in(cx, handle, "please look at @main");
        assert_eq!(completions(cx, handle), ["main.rs"]);
        press(cx, handle, "home");
        press(cx, handle, "enter");
        assert_eq!(prompts(&sent), [ToServer::Prompt { workspace: 1, text: "please look at @main".into(), images: vec![], files: vec![] }]);
    }

    #[gpui_kit::test]
    fn each_workspace_keeps_its_draft(cx: &mut TestAppContext) {
        let root = crate::layout::scratch("composer-drafts");
        std::fs::write(root.join("main.rs"), "").unwrap();
        let (handle, composer, sent) = open_all(cx, vec![chat(ChatStatus::Quiet), ChatInfo { workspace: 2, ..chat(ChatStatus::Quiet) }], &root);
        type_in(cx, handle, "@main");
        assert_eq!(completions(cx, handle), ["main.rs"]);
        press(cx, handle, "enter");
        type_in(cx, handle, "draft");
        switch(cx, handle, &composer, 2);
        assert_eq!(text(cx, &composer), "");
        type_in(cx, handle, "b");
        press(cx, handle, "enter");
        switch(cx, handle, &composer, 1);
        assert_eq!(text(cx, &composer), "draft");
        press(cx, handle, "enter");
        assert_eq!(
            prompts(&sent),
            [
                ToServer::Prompt { workspace: 2, text: "b".into(), images: vec![], files: vec![] },
                ToServer::Prompt { workspace: 1, text: "draft".into(), images: vec![], files: vec!["main.rs".into()] }
            ]
        );
    }

    #[gpui_kit::test]
    fn an_unqueued_prompt_returns_to_its_workspace_draft(cx: &mut TestAppContext) {
        let (handle, composer, sent) = open_all(cx, vec![chat(ChatStatus::Working), ChatInfo { workspace: 2, ..chat(ChatStatus::Quiet) }], Path::new("/a"));
        type_in(cx, handle, "draft");
        let image = transcript::Image { mime: "image/png".into(), data: transcript::base64(b"png") };
        let unqueued = |workspace, text: &str| ToClient::Unqueued { workspace, text: text.into(), files: vec!["main.rs".into()], images: vec![image.clone()] };
        let model = composer.read_with(cx, |c, _| c.model.clone());
        for message in [unqueued(1, "again"), unqueued(2, "other")] {
            cx.update_window(handle, |_, window, cx| model.update(cx, |m, cx| m.apply(client::Event::Message(message), window, cx))).unwrap();
        }
        cx.run_until_parked();
        assert_eq!(text(cx, &composer), "draft\nagain");
        press(cx, handle, "enter");
        switch(cx, handle, &composer, 2);
        assert_eq!(text(cx, &composer), "other");
        press(cx, handle, "enter");
        let prompt = |workspace, text: &str| ToServer::Prompt { workspace, text: text.into(), images: vec![image.clone()], files: vec!["main.rs".into()] };
        assert_eq!(prompts(&sent), [prompt(1, "draft\nagain"), prompt(2, "other")]);
    }

    #[gpui_kit::test]
    fn a_new_workspace_with_a_deleted_ones_id_starts_empty(cx: &mut TestAppContext) {
        let (handle, composer, _) = open_all(cx, vec![chat(ChatStatus::Quiet), ChatInfo { workspace: 2, ..chat(ChatStatus::Quiet) }], Path::new("/a"));
        let show = |cx: &mut TestAppContext, list: Vec<u64>, current: u64| {
            composer.update(cx, |c, cx| c.model.update(cx, |m, cx| {
                (m.workspaces, m.current) = (list.iter().map(|&id| ws(id, "/a")).collect(), Some(current));
                cx.notify();
            }));
            cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        };
        show(cx, vec![1, 2], 2);
        type_in(cx, handle, "draft");
        show(cx, vec![1], 1);
        show(cx, vec![1, 2], 2);
        assert_eq!(text(cx, &composer), "");
    }

    #[gpui_kit::test]
    fn escape_stops_a_running_turn_once_the_list_is_closed(cx: &mut TestAppContext) {
        let commands = vec![serde_json::from_value(json!({"name": "review", "description": ""})).unwrap()];
        let (handle, _, sent) = open(cx, ChatInfo { commands, ..chat(ChatStatus::Working) }, Path::new("/a"));
        let cancels = || sent.lock().unwrap().iter().filter(|m| **m == ToServer::Cancel { workspace: 1 }).count();
        type_in(cx, handle, "/re");
        assert_eq!(completions(cx, handle), ["review"]);
        press(cx, handle, "escape");
        assert!(completions(cx, handle).is_empty());
        assert_eq!(cancels(), 0);
        press(cx, handle, "escape");
        assert_eq!(cancels(), 1);
        let stop_key = cx.update_window(handle, |_, window, _| gpui_kit::component::kbd::Kbd::binding_for_action(&Stop, Some("Composer"), window).is_some());
        assert!(stop_key.unwrap(), "Stop's tooltip finds its key");
    }

    #[gpui_kit::test]
    fn up_and_down_move_the_selection(cx: &mut TestAppContext) {
        let commands = ["review", "reset"].map(|name| serde_json::from_value(json!({"name": name, "description": ""})).unwrap()).to_vec();
        let (handle, composer, _) = open(cx, ChatInfo { commands, ..chat(ChatStatus::Quiet) }, Path::new("/a"));
        type_in(cx, handle, "/re");
        for (key, row) in [("down", 1), ("up", 0), ("up", 1)] {
            press(cx, handle, key);
            let selected = cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (0..2).map(|ix| window.find(format!("completion-{ix}")).selected()).collect::<Vec<_>>()
            });
            assert_eq!(selected.unwrap(), (0..2).map(|ix| Some(ix == row)).collect::<Vec<_>>(), "after {key}");
        }
        press(cx, handle, "enter");
        assert_eq!(text(cx, &composer), "/reset ");
    }
}
