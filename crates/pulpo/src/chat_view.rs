use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::base::SelectableText;
use gpui_kit::base::text::CodeBlock;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, Image, ImageFormat, InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, StyledImage as _, StyledText, Subscription, TestSupportExt as _, Window, div, img, px, relative,
};
use pulpo_server::acp;
use pulpo_server::proto::{ChatInfo, ChatStatus, Queued, ToServer};
use pulpo_server::transcript::{self, Change, Item};

use crate::composer::Composer;
use crate::model::Model;
use crate::spin::{Dots, Spin};
use crate::theme;

const WIDTH: Pixels = px(720.);
const SIDE: Pixels = px(40.);

enum Row {
    Plain,
    Markdown(Entity<TextViewState>),
    Images(Vec<Arc<Image>>),
}

pub struct RunCommand(pub String);

pub fn is_shell(lang: &str) -> bool {
    ["bash", "sh", "shell", "zsh", "console"].iter().any(|shell| shell.eq_ignore_ascii_case(lang))
}

pub struct ChatView {
    model: Entity<Model>,
    scroller: Entity<MessageScrollerState>,
    rows: Vec<Row>,
    open: HashSet<usize>,
    groups: HashSet<usize>,
    seen: Option<u64>,
    busy_since: HashMap<u64, Instant>,
    composer: Option<Entity<Composer>>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<RunCommand> for ChatView {}

impl ChatView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let _subscriptions = [
            cx.observe(&model, |this, model, cx| {
                this.track_busy(model.read(cx));
                model.update(cx, |m, cx| m.show_chat(m.current, cx));
                cx.notify();
            }),
            cx.subscribe(&model, |this, _, change: &Change, cx| this.apply(*change, cx)),
        ];
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let mut this = Self { model, scroller, rows: vec![], open: HashSet::new(), groups: HashSet::new(), seen: None, busy_since: HashMap::new(), composer: None, _subscriptions };
        this.apply(Change::Reset, cx);
        this
    }

    fn track_busy(&mut self, m: &Model) {
        let now = Instant::now();
        self.busy_since.retain(|ws, _| m.chats.iter().any(|c| c.workspace == *ws && busy(c)));
        for c in m.chats.iter().filter(|c| busy(c)) {
            self.busy_since.entry(c.workspace).or_insert(now);
        }
    }

    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer(window, cx).update(cx, |composer, cx| composer.focus(window, cx));
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Composer> {
        let model = self.model.clone();
        self.composer.get_or_insert_with(|| cx.new(|cx| Composer::new(model, window, cx))).clone()
    }

    fn items<'a>(&self, cx: &'a App) -> &'a [Item] {
        self.model.read(cx).transcript.as_ref().map_or(&[], |(_, t)| &t.items)
    }

    fn apply(&mut self, change: Change, cx: &mut Context<Self>) {
        match change {
            Change::None => {}
            Change::Appended => {
                let item = self.items(cx).last().cloned();
                let row = row(item.as_ref(), cx);
                self.rows.push(row);
                self.scroller.update(cx, |s, cx| s.append(1, cx));
                let items = self.items(cx);
                if let Some(run) = run(items, items.len().saturating_sub(1)) {
                    self.scroller.update(cx, |s, cx| s.remeasure_items(run, cx));
                }
            }
            Change::Updated(ix) => {
                let markdown = match self.items(cx).get(ix) {
                    Some(Item::Agent { markdown }) => Some(markdown.clone()),
                    _ => None,
                };
                if let (Some(markdown), Some(Row::Markdown(state))) = (markdown, self.rows.get(ix)) {
                    state.update(cx, |state, cx| state.set_text(&markdown, cx));
                }
                self.scroller.update(cx, |s, cx| s.remeasure_items(ix..ix + 1, cx));
            }
            Change::Reset => {
                let items = self.items(cx).to_vec();
                let rows = items.iter().map(|item| row(Some(item), cx)).collect();
                for row in std::mem::replace(&mut self.rows, rows) {
                    if let Row::Images(images) = row {
                        images.into_iter().for_each(|image| image.remove_asset(cx));
                    }
                }
                self.open.clear();
                self.groups.clear();
                let count = self.rows.len();
                self.scroller.update(cx, |s, cx| s.reset(count, cx));
            }
        }
        cx.notify();
    }

    fn toggle(this: &Entity<Self>, rows: Range<usize>, set: fn(&mut Self) -> &mut HashSet<usize>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = this.clone();
        move |_, _, cx| {
            this.update(cx, |view, cx| {
                if !set(view).remove(&rows.start) {
                    set(view).insert(rows.start);
                }
                view.scroller.update(cx, |s, cx| s.remeasure_items(rows.clone(), cx));
                cx.notify();
            })
        }
    }

    fn item(&self, this: &Entity<Self>, ix: usize, cx: &App) -> AnyElement {
        let m = self.model.read(cx);
        let Some((workspace, items)) = m.transcript.as_ref().map(|(w, t)| (*w, &t.items)) else { return div().into_any_element() };
        let Some(item) = items.get(ix) else { return div().into_any_element() };
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let open = self.open.contains(&ix);
        let run = run(items, ix);
        let expanded = run.as_ref().is_none_or(|run| self.groups.contains(&run.start));
        if run.as_ref().is_some_and(|run| run.start < ix) && !expanded {
            return div().into_any_element();
        }
        let header = run.filter(|run| run.start == ix).map(|run| {
            let summary = summary(&items[run.clone()]);
            h_flex()
                .id(SharedString::from(format!("tools-{ix}")))
                .test_support()
                .aria_label(summary.clone())
                .aria_expanded(expanded)
                .gap_1()
                .text_color(muted)
                .cursor_pointer()
                .on_click(Self::toggle(this, run, |view| &mut view.groups))
                .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(theme::icon_size()))
                .child(summary)
        });
        let card = || v_flex().rounded(px(8.)).border_1().border_color(border).bg(theme.popover).overflow_hidden();
        let note = skipped_note(m.skipped).filter(|_| ix == 0).map(|note| div().id("skipped").test_support().aria_label(note.clone()).text_color(muted).child(note));
        let element = match item {
            Item::User { text, files, .. } => {
                let images = match self.rows.get(ix) {
                    Some(Row::Images(images)) => images.clone(),
                    _ => vec![],
                };
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(
                        bubble(cx)
                            .when(!images.is_empty(), |el| el.child(h_flex().flex_wrap().gap_2().children(images.into_iter().map(|image| img(image).size(px(64.)).rounded(px(6.)).object_fit(ObjectFit::Cover)))))
                            .when(!files.is_empty(), |el| el.child(h_flex().flex_wrap().gap_1().children(files.iter().map(|path| file_chip(path, cx)))))
                            .when(!text.is_empty(), |el| el.child(div().id(SharedString::from(format!("user-{ix}"))).test_support().cursor_text().child(SelectableText::new("text", text.clone()).highlights(references(text))))),
                    )
                    .into_any_element()
            }
            Item::Agent { .. } => match self.rows.get(ix) {
                Some(Row::Markdown(state)) => {
                    let this = this.clone();
                    let text = TextView::new(state).code_block_actions(move |block, _, cx| code_block_actions(&this, block, cx));
                    div().id(SharedString::from(format!("agent-{ix}"))).test_support().aria_label("Agent message").cursor_text().child(text).into_any_element()
                }
                _ => div().into_any_element(),
            },
            Item::Thought { text } => v_flex()
                .gap_1()
                .text_color(muted)
                .child(
                    h_flex()
                        .id(SharedString::from(format!("thought-{ix}")))
                        .test_support()
                        .aria_label("Thinking")
                        .aria_expanded(open)
                        .gap_1()
                        .cursor_pointer()
                        .on_click(Self::toggle(this, ix..ix + 1, |view| &mut view.open))
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(theme::icon_size()))
                        .child("Thinking"),
                )
                .when(open, |el| el.child(div().pl_5().child(text.clone())))
                .into_any_element(),
            Item::Tool { title, kind, status, content, .. } => {
                let status = match status {
                    acp::ToolCallStatus::Completed => Icon::new(IconName::Check).size(theme::icon_size()).text_color(muted).into_any_element(),
                    acp::ToolCallStatus::Failed => Icon::new(IconName::Close).size(theme::icon_size()).text_color(theme.danger).into_any_element(),
                    _ => Spin::new(SharedString::from(format!("tool-spin-{ix}")), Size::Size(theme::icon_size()), muted).into_any_element(),
                };
                card()
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("tool-{ix}")))
                            .test_support()
                            .aria_label(title.clone())
                            .aria_expanded(open)
                            .h(px(32.))
                            .px_3()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(Self::toggle(this, ix..ix + 1, |view| &mut view.open))
                            .child(kind_icon(*kind).size(theme::icon_size()).text_color(muted))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(title.split_whitespace().collect::<Vec<_>>().join(" ")))
                            .child(status),
                    )
                    .when(open && !content.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .id(SharedString::from(format!("tool-output-{ix}")))
                                .max_h(px(400.))
                                .overflow_y_scroll()
                                .py_1()
                                .border_t_1()
                                .border_color(border)
                                .font_family(theme.mono_font_family.clone())
                                .text_size(theme::text())
                                .children(content.iter().filter_map(|content| tool_output(content, muted))),
                        )
                    })
                    .into_any_element()
            }
            Item::Plan { entries } => v_flex()
                .gap_1()
                .children(entries.iter().map(|entry| {
                    let (icon, done) = match entry.status {
                        acp::PlanEntryStatus::Completed => (Icon::new(IconName::CircleCheck), true),
                        acp::PlanEntryStatus::InProgress => (Icon::new(LucideIcon::CircleDot), false),
                        _ => (Icon::new(LucideIcon::Circle), false),
                    };
                    h_flex().gap_2().child(icon.size(theme::icon_size()).text_color(muted)).child(div().when(done, |el| el.text_color(muted)).child(entry.content.clone()))
                }))
                .into_any_element(),
            Item::Permission { request, title, options, answer } => {
                let mut options = options.clone();
                options.sort_by_key(|o| !matches!(o.kind, acp::PermissionOptionKind::AllowOnce | acp::PermissionOptionKind::AllowAlways));
                let body = match answer {
                    None => h_flex()
                        .gap_2()
                        .children(options.iter().enumerate().map(|(n, o)| {
                            let (model, request, option) = (self.model.clone(), *request, o.option_id.to_string());
                            Button::new(SharedString::from(format!("answer-{request}-{option}")))
                                .label(o.name.clone())
                                .cursor_pointer()
                                .map(|button| if n == 0 { button.primary() } else { button.outline() })
                                .on_click(move |_, _, cx| model.read(cx).send(&ToServer::Answer { workspace, request, option: Some(option.clone()) }))
                        }))
                        .into_any_element(),
                    Some(chosen) => {
                        let name = chosen.as_ref().and_then(|id| options.iter().find(|o| o.option_id.to_string() == *id)).map_or("Cancelled".into(), |o| o.name.clone());
                        div().id(SharedString::from(format!("answer-{request}"))).test_support().aria_label(name.clone()).text_color(muted).child(name).into_any_element()
                    }
                };
                card().gap_2().p_3().child(title.clone()).child(body).into_any_element()
            }
            Item::Ended { error: Some(error), .. } => div().text_color(theme.danger).child(error.clone()).into_any_element(),
            Item::Ended { .. } | Item::Session { .. } => match note {
                Some(note) => return column(note).pb_4().into_any_element(),
                None => return div().into_any_element(),
            },
        };
        column(v_flex().gap_4().children(note).children(header).when(expanded, |el| el.child(element))).id(SharedString::from(format!("chat-item-{ix}"))).pb_4().into_any_element()
    }
}

/// The tool calls and thoughts in a row around `ix`, when they hold more than one tool call.
fn run(items: &[Item], ix: usize) -> Option<Range<usize>> {
    let step = |item: &Item| matches!(item, Item::Tool { .. } | Item::Thought { .. });
    if !step(items.get(ix)?) {
        return None;
    }
    let start = items[..ix].iter().rposition(|item| !step(item)).map_or(0, |at| at + 1);
    let end = items[ix..].iter().position(|item| !step(item)).map_or(items.len(), |at| ix + at);
    (items[start..end].iter().filter(|item| matches!(item, Item::Tool { .. })).count() > 1).then_some(start..end)
}

fn summary(items: &[Item]) -> String {
    let mut counts: Vec<(&str, &str, usize)> = vec![];
    for item in items {
        let Item::Tool { kind, .. } = item else { continue };
        let (verb, noun) = match kind {
            acp::ToolKind::Read => ("read", "file"),
            acp::ToolKind::Edit => ("edited", "file"),
            acp::ToolKind::Delete => ("deleted", "file"),
            acp::ToolKind::Move => ("moved", "file"),
            acp::ToolKind::Search => ("searched", "pattern"),
            acp::ToolKind::Execute => ("ran", "command"),
            acp::ToolKind::Fetch => ("fetched", "page"),
            _ => ("used", "tool"),
        };
        match counts.iter_mut().find(|(v, n, _)| (*v, *n) == (verb, noun)) {
            Some((_, _, count)) => *count += 1,
            None => counts.push((verb, noun, 1)),
        }
    }
    let text = counts.iter().map(|(verb, noun, n)| format!("{verb} {n} {noun}{}", if *n == 1 { "" } else { "s" })).collect::<Vec<_>>().join(", ");
    text[..1].to_uppercase() + &text[1..]
}

fn skipped_note(skipped: usize) -> Option<String> {
    (skipped > 0).then(|| format!("{skipped} earlier messages not shown"))
}

fn row(item: Option<&Item>, cx: &mut Context<ChatView>) -> Row {
    match item {
        Some(Item::Agent { markdown }) => Row::Markdown(cx.new(|cx| TextViewState::markdown(markdown, cx).selectable(true))),
        Some(Item::User { images, .. }) if !images.is_empty() => Row::Images(images.iter().filter_map(decode).collect()),
        _ => Row::Plain,
    }
}

fn code_block_actions(this: &Entity<ChatView>, block: &CodeBlock, cx: &App) -> impl IntoElement + use<> {
    let (code, muted) = (block.code().to_string(), cx.theme().muted_foreground);
    let run = block.lang().is_some_and(|lang| is_shell(&lang)).then(|| {
        let (this, code) = (this.clone(), code.clone());
        theme::icon_button("run", Icon::new(IconName::Play).text_color(muted)).tooltip("Run in terminal").on_click(move |_, _, cx| this.update(cx, |_, cx| cx.emit(RunCommand(code.clone()))))
    });
    let one_line = !code.trim_end().contains('\n');
    let copy = theme::icon_button("copy", Icon::new(IconName::Copy).text_color(muted)).tooltip("Copy").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.clone())));
    // The kit pins actions near the block's top: this centers them on a one-line block.
    h_flex().when(one_line, |el| el.mt(px(5.))).children(run).child(copy)
}

fn bubble(cx: &App) -> Div {
    v_flex().max_w(relative(0.8)).gap_2().px_4().py_2p5().rounded(px(16.)).bg(cx.theme().accent)
}

fn queued(model: &Entity<Model>, workspace: u64, queued: &Queued, cx: &App) -> impl IntoElement {
    let (id, muted, group) = (queued.id, cx.theme().muted_foreground, SharedString::from(format!("queued-{}", queued.id)));
    let caption = caption(queued.files.len(), queued.images as usize);
    let button = |name: &str, icon: Icon, tooltip: &'static str, message: ToServer| {
        let model = model.clone();
        theme::icon_button(SharedString::from(format!("{name}-queued-{id}")), icon.text_color(muted))
            .size_4()
            .tooltip(tooltip)
            .on_click(move |_, _, cx| model.read(cx).send(&message))
    };
    v_flex()
        .id(group.clone())
        .test_support()
        .aria_label(caption.clone())
        .group(group.clone())
        .items_end()
        .gap_1()
        .when(!queued.text.is_empty(), |el| el.child(bubble(cx).child(StyledText::new(queued.text.clone()).with_highlights(references(&queued.text)))))
        .child(
            h_flex()
                .gap_2()
                .text_size(px(11.))
                .text_color(muted)
                .child(
                    h_flex()
                        .gap_1()
                        .opacity(0.4)
                        .group_hover(group, |style| style.opacity(1.))
                        .child(button("send", Icon::new(IconName::ArrowUp), "Send now", ToServer::SendNow { workspace, id }))
                        .child(button("edit", Icon::new(LucideIcon::Pencil), "Edit", ToServer::Unqueue { workspace, id, edit: true }))
                        .child(button("remove", Icon::new(IconName::Close), "Remove", ToServer::Unqueue { workspace, id, edit: false })),
                )
                .child(caption),
        )
}

fn caption(files: usize, images: usize) -> String {
    let count = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
    let attached: Vec<String> = [count(files, "file"), count(images, "image")].into_iter().flatten().collect();
    if attached.is_empty() { "Queued".into() } else { format!("Queued · {}", attached.join(", ")) }
}

/// A leading `/command` and any `@reference`, drawn in the accent color.
fn references(text: &str) -> Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)> {
    let style = gpui_kit::HighlightStyle { color: Some(theme::working()), ..Default::default() };
    let mut at = 0;
    text.split_inclusive(char::is_whitespace)
        .filter_map(|word| {
            let start = at;
            at += word.len();
            let token = word.trim_end();
            ((token.starts_with('/') && start == 0 || token.starts_with('@')) && token.len() > 1).then(|| (start..start + token.len(), style))
        })
        .collect()
}

fn busy(chat: &ChatInfo) -> bool {
    matches!(chat.status, ChatStatus::Working | ChatStatus::Waiting)
}

fn column(child: impl IntoElement) -> Div {
    h_flex().w_full().justify_center().child(div().w_full().max_w(WIDTH).child(child))
}

fn kind_icon(kind: acp::ToolKind) -> Icon {
    match kind {
        acp::ToolKind::Read => Icon::new(IconName::FileText),
        acp::ToolKind::Edit => Icon::new(LucideIcon::Pencil),
        acp::ToolKind::Delete => Icon::new(IconName::Delete),
        acp::ToolKind::Move => Icon::new(IconName::ArrowRight),
        acp::ToolKind::Search => Icon::new(IconName::Search),
        acp::ToolKind::Execute => Icon::new(IconName::SquareTerminal),
        acp::ToolKind::Think => Icon::new(LucideIcon::Brain),
        acp::ToolKind::Fetch => Icon::new(IconName::Globe),
        _ => Icon::new(LucideIcon::Wrench),
    }
}

fn tool_output(content: &acp::ToolCallContent, muted: gpui_kit::Hsla) -> Option<AnyElement> {
    match content {
        acp::ToolCallContent::Diff(diff) => Some(
            v_flex()
                .child(div().px_3().py_1().text_color(muted).child(diff.path.display().to_string()))
                .children(diff.old_text.iter().flat_map(|old| old.lines()).map(|line| div().px_3().bg(theme::removed()).child(format!("- {line}"))))
                .children(diff.new_text.lines().map(|line| div().px_3().bg(theme::added()).child(format!("+ {line}"))))
                .into_any_element(),
        ),
        acp::ToolCallContent::Content(acp::Content { content: acp::ContentBlock::Text(text), .. }) => Some(div().px_3().py_1().child(text.text.clone()).into_any_element()),
        _ => None,
    }
}

fn file_chip(path: &Path, cx: &App) -> Div {
    h_flex()
        .gap_1()
        .h(px(24.))
        .px_2()
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().border)
        .child(Icon::new(IconName::File).size(theme::icon_size()).text_color(cx.theme().muted_foreground))
        .child(path.display().to_string())
}

/// What the agent is busy with, in words: the kind of tool it runs since the last prompt, else what it last did.
fn activity(items: &[Item]) -> &'static str {
    let turn = items.iter().rposition(|item| matches!(item, Item::User { .. })).map_or(items, |ix| &items[ix + 1..]);
    let running = turn.iter().rev().find_map(|item| match item {
        Item::Tool { kind, status: acp::ToolCallStatus::Pending | acp::ToolCallStatus::InProgress, .. } => Some(match kind {
            acp::ToolKind::Read => "Reading files",
            acp::ToolKind::Edit => "Editing files",
            acp::ToolKind::Delete => "Deleting files",
            acp::ToolKind::Move => "Moving files",
            acp::ToolKind::Search => "Searching",
            acp::ToolKind::Execute => "Running a command",
            acp::ToolKind::Think => "Thinking",
            acp::ToolKind::Fetch => "Reading the web",
            acp::ToolKind::SwitchMode => "Switching mode",
            _ => "Working",
        }),
        _ => None,
    });
    running.unwrap_or(match turn.last() {
        Some(Item::Thought { .. }) => "Thinking",
        Some(Item::Agent { .. }) => "Writing",
        _ => "Working",
    })
}

pub fn encode(image: &Image) -> transcript::Image {
    transcript::Image { mime: image.format.mime_type().into(), data: transcript::base64(&image.bytes) }
}

pub fn decode(image: &transcript::Image) -> Option<Arc<Image>> {
    let format = ImageFormat::from_mime_type(&image.mime)?;
    Some(Arc::new(Image::from_bytes(format, unbase64(&image.data))))
}

fn unbase64(text: &str) -> Vec<u8> {
    let digit = |b: u8| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let digits: Vec<u32> = text.bytes().filter_map(digit).map(u32::from).collect();
    digits
        .chunks(4)
        .flat_map(|chunk| {
            let n = chunk.iter().enumerate().fold(0, |n, (i, d)| n | d << (18 - 6 * i));
            (0..chunk.len() - 1).map(move |i| (n >> (16 - 8 * i)) as u8)
        })
        .collect()
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let chat = m.current_chat().cloned();
        let to_read = chat.as_ref().filter(|c| c.status == ChatStatus::ToRead && window.is_window_active()).map(|c| c.workspace);
        if let Some(workspace) = to_read.filter(|_| to_read != self.seen) {
            m.send(&ToServer::ChatSeen { workspace });
        }
        self.seen = to_read;
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let body = if self.rows.is_empty() {
            let starting = chat.as_ref().filter(|c| c.status == ChatStatus::Starting).map(|c| format!("Starting {}\u{2026}", c.agent));
            v_flex().size_full().items_center().justify_center().text_color(muted).children(skipped_note(m.skipped)).children(starting).into_any_element()
        } else {
            let view = cx.entity();
            MessageScroller::new("chat", self.scroller.clone(), move |ix, _, cx| view.read(cx).item(&view, ix, cx))
                .with_row_style(StyleRefinement::default().px(SIDE).pb_0())
                .with_list_style(StyleRefinement::default().pt_8().pb_4())
                .into_any_element()
        };
        let bar = || h_flex().justify_between().gap_3().mb_3().px_3().py_2().rounded(px(8.)).border_1().border_color(border).bg(theme.popover);
        let read_only = chat.as_ref().filter(|c| c.read_only).map(|c| {
            let (model, workspace) = (self.model.clone(), c.workspace);
            column(
                bar()
                    .child(div().text_color(muted).child("This session can't be continued here."))
                    .child(Button::new("new-session").primary().cursor_pointer().label("Continue in a new session").on_click(move |_, _, cx| model.read(cx).send(&ToServer::NewSession { workspace }))),
            )
        });
        let failed = chat.as_ref().filter(|c| c.status == ChatStatus::Failed).map(|c| {
            let (model, workspace) = (self.model.clone(), c.workspace);
            column(
                bar()
                    .child(div().min_w_0().text_color(theme.danger).child(c.error.clone().unwrap_or_default()))
                    .child(
                        h_flex()
                            .gap_2()
                            .when(c.session.is_some(), |el| {
                                let model = model.clone();
                                el.child(Button::new("new-session").outline().cursor_pointer().label("Continue in a new session").on_click(move |_, _, cx| model.read(cx).send(&ToServer::NewSession { workspace })))
                            })
                            .child(Button::new("retry-chat").cursor_pointer().label("Retry").on_click(move |_, _, cx| model.read(cx).send(&ToServer::RetryChat { workspace }))),
                    ),
            )
        });
        let queue = chat.as_ref().filter(|c| !c.queue.is_empty()).map(|c| column(v_flex().gap_3().mb_3().children(c.queue.iter().map(|q| queued(&self.model, c.workspace, q, cx)))));
        let working = chat.as_ref().filter(|c| busy(c)).map(|c| {
            let seconds = self.busy_since.get(&c.workspace).map_or(0, |since| since.elapsed().as_secs()) + 1;
            let doing = if c.status == ChatStatus::Waiting { "Waiting for you" } else { activity(self.items(cx)) };
            let time = if seconds < 60 { format!("{seconds}s") } else { format!("{}m {}s", seconds / 60, seconds % 60) };
            column(
                h_flex()
                    .id("working")
                    .test_support()
                    .aria_label(format!("{doing} · {time}"))
                    .gap_2()
                    .mb_6()
                    .text_color(muted)
                    .child(Dots::new("working-dots", theme.primary))
                    .child(div().min_w_0().truncate().child(doing))
                    .child(div().flex_shrink_0().child(time)),
            )
        });
        let composer = self.composer(window, cx);
        let bottom = |el: Option<Div>| el.map(|el| div().px(SIDE).child(el));
        v_flex()
            .size_full()
            .text_size(theme::text())
            .child(div().flex_1().min_h_0().child(body))
            .children(bottom(queue))
            .children(bottom(working))
            .child(div().px(SIDE).child(column(composer)))
            .children(bottom(read_only))
            .children(bottom(failed))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, TestAppContext, Window, WindowBounds, WindowOptions, px, size};
    use pulpo_server::client::{self, Event};
    use pulpo_server::proto::{ChatInfo, ChatStatus, ToClient, ToServer};
    use pulpo_server::transcript::Entry;
    use serde_json::json;

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    fn chat(workspace: u64, status: ChatStatus) -> ChatInfo {
        ChatInfo { workspace, agent: "Claude".into(), status, session: Some("s1".into()), read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] }
    }

    fn chunk(text: &str) -> Entry {
        Entry::Update { update: serde_json::from_value(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})).unwrap() }
    }

    fn prompt(text: &str) -> Entry {
        Entry::Prompt { text: text.into(), images: vec![], files: vec![] }
    }

    fn setup(cx: &mut TestAppContext, chats: Vec<ChatInfo>) -> (Arc<Mutex<Vec<ToServer>>>, Entity<Model>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("chat"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/a")], current: Some(1), link: Some(link), connected: true, chats, ..Default::default() }));
        (sent, model)
    }

    fn options() -> WindowOptions {
        WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) })), ..Default::default() }
    }

    fn open(cx: &mut TestAppContext, chats: Vec<ChatInfo>) -> (AnyWindowHandle, Arc<Mutex<Vec<ToServer>>>, Entity<Model>, Entity<ChatView>) {
        let (sent, model) = setup(cx, chats);
        let (handle, view) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| ChatView::new(model.clone(), cx))).unwrap());
        let list = model.read_with(cx, |m, _| m.workspaces.clone());
        apply(cx, handle, &model, ToClient::Workspaces { list });
        (handle, sent, model, view)
    }

    fn apply(cx: &mut TestAppContext, handle: AnyWindowHandle, model: &Entity<Model>, message: ToClient) {
        cx.update_window(handle, |_, window, cx| model.update(cx, |m, cx| m.apply(Event::Message(message), window, cx))).unwrap();
        cx.run_until_parked();
    }

    fn agent_rows(window: &Window) -> Vec<String> {
        let texts = gpui_kit::base::test_support::texts(window);
        window.find_all_by_label("Agent message").iter().map(|row| texts.iter().filter(|t| t.path().starts_with(row.path())).map(|t| t.text()).collect()).collect()
    }

    #[gpui_kit::test]
    fn shows_the_current_workspace_chat(cx: &mut TestAppContext) {
        let (sent, model) = setup(cx, vec![chat(1, ChatStatus::Quiet), chat(2, ChatStatus::Quiet)]);
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("workspace-2", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(sent.lock().unwrap().contains(&ToServer::Chat { workspace: Some(2) }));
        apply(cx, handle, &model, ToClient::Transcript { workspace: 2, entries: vec![Entry::Started { agent: "Claude".into(), session: "s1".into() }, prompt("hello")], skipped: 0 });
        for text in ["echo: ", "hello"] {
            apply(cx, handle, &model, ToClient::ChatEntry { workspace: 2, entry: chunk(text) });
        }
        let rows = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                agent_rows(window)
            })
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("echo: hello"), "{rows:?}");
    }

    #[test]
    fn is_shell_matches_the_spec_languages() {
        for lang in ["bash", "sh", "shell", "zsh", "console", "Bash", "ZSH"] {
            assert!(is_shell(lang), "{lang}");
        }
        for lang in ["rust", "", "python", "shellscript"] {
            assert!(!is_shell(lang), "{lang}");
        }
    }

    #[gpui_kit::test]
    fn shell_blocks_get_run_and_copy(cx: &mut TestAppContext) {
        let (sent, model) = setup(cx, vec![chat(1, ChatStatus::Quiet)]);
        model.update(cx, |m, _| m.last_terminal.insert(1, 7));
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        let list = model.read_with(cx, |m, _| m.workspaces.clone());
        apply(cx, handle, &model, ToClient::Workspaces { list });
        let text = "```bash\nls -la\n```\n\n```rust\nfn main() {}\n```\n";
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("show"), chunk(text)], skipped: 0 });
        let tooltips = |window: &Window, tooltip: &str| window.elements().iter().filter(|e| e.description() == Some(tooltip)).count();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!((tooltips(window, "Run in terminal"), tooltips(window, "Copy")), (1, 2));
            window.click("run", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let sent = sent.lock().unwrap();
        assert!(sent.iter().any(|m| matches!(m, ToServer::Run { workspace: 1, terminal: Some(7), command, .. } if command.trim_end() == "ls -la")), "{sent:?}");
    }

    #[gpui_kit::test]
    fn messages_can_be_selected_and_copied(cx: &mut TestAppContext) {
        let (_, model) = setup(cx, vec![chat(1, ChatStatus::Quiet)]);
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options(), cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        let list = model.read_with(cx, |m, _| m.workspaces.clone());
        apply(cx, handle, &model, ToClient::Workspaces { list });
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("hello there"), chunk("general kenobi")], skipped: 0 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for (id, message) in [("user-0", "hello there"), ("agent-1", "general kenobi")] {
                let bounds = window.find(id).bounds();
                window.drag(bounds.origin + gpui_kit::point(px(1.), bounds.size.height / 2.), bounds.top_right() + gpui_kit::point(px(20.), bounds.size.height / 2.), cx);
                window.press("cmd-c", cx);
                assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(message));
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn streams_into_the_last_row_only(cx: &mut TestAppContext) {
        let (handle, _, model, view) = open(cx, vec![chat(1, ChatStatus::Working)]);
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("count")], skipped: 0 });
        for n in 0..50 {
            apply(cx, handle, &model, ToClient::ChatEntry { workspace: 1, entry: chunk(&format!("{n} ")) });
        }
        assert_eq!(view.read_with(cx, |view, cx| view.scroller.read(cx).item_count()), 2);
    }

    #[test]
    fn the_working_line_says_what_the_agent_does() {
        let tool = |title: &str, status| Item::Tool { id: title.into(), title: title.into(), kind: if title.starts_with("Run") { acp::ToolKind::Execute } else { acp::ToolKind::Edit }, status, content: vec![] };
        let user = Item::User { text: "go".into(), images: vec![], files: vec![] };
        assert_eq!(activity(&[]), "Working");
        assert_eq!(activity(&[tool("Run ls", acp::ToolCallStatus::InProgress), user.clone()]), "Working", "an older turn's tool is over");
        assert_eq!(activity(&[user.clone(), tool("Run make test", acp::ToolCallStatus::InProgress), Item::Agent { markdown: "x".into() }]), "Running a command");
        assert_eq!(activity(&[user.clone(), tool("Edit spec.md", acp::ToolCallStatus::Pending)]), "Editing files");
        assert_eq!(activity(&[user.clone(), tool("Run ls", acp::ToolCallStatus::Completed), Item::Thought { text: "hm".into() }]), "Thinking");
        assert_eq!(activity(&[user, tool("Run ls", acp::ToolCallStatus::Completed), Item::Agent { markdown: "x".into() }]), "Writing");
    }

    #[test]
    fn groups_tool_calls_in_a_row() {
        let tool = |kind| Item::Tool { id: String::new(), title: String::new(), kind, status: acp::ToolCallStatus::Completed, content: vec![] };
        let (user, thought) = (Item::User { text: "go".into(), images: vec![], files: vec![] }, Item::Thought { text: "hm".into() });
        let items = [user.clone(), tool(acp::ToolKind::Execute), thought, tool(acp::ToolKind::Read), tool(acp::ToolKind::Execute), user, tool(acp::ToolKind::Execute)];
        assert_eq!((run(&items, 0), run(&items, 3), run(&items, 6)), (None, Some(1..5), None), "a lone tool call stays as it is");
        assert_eq!(summary(&items[1..5]), "Ran 2 commands, read 1 file");
    }

    #[gpui_kit::test]
    fn folds_tool_calls_in_a_row_into_one_line(cx: &mut TestAppContext) {
        let (handle, _, model, _) = open(cx, vec![chat(1, ChatStatus::Quiet)]);
        let call = |id: &str| Entry::Update { update: serde_json::from_value(json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": id, "kind": "execute", "status": "completed"})).unwrap() };
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("go"), call("ls"), call("pwd")], skipped: 0 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("tools-1").label(), Some("Ran 2 commands"));
            assert!(window.try_find("tool-1").is_none() && window.try_find("tool-2").is_none());
            window.click("tools-1", cx);
            window.render_frame(cx);
            assert!(window.try_find("tool-1").is_some() && window.try_find("tool-2").is_some());
        })
        .unwrap();
    }

    #[test]
    fn colors_a_leading_command_and_references() {
        let ranges: Vec<_> = references("/builder:start look at @src/x.rs now /not").into_iter().map(|(r, _)| r).collect();
        assert_eq!(ranges, [0..14, 23..32]);
    }

    #[gpui_kit::test]
    fn shows_queued_prompts_and_that_the_agent_works(cx: &mut TestAppContext) {
        let queue = vec![Queued { id: 4, text: "second".into(), files: vec!["a.rs".into(), "b.rs".into()], images: 1 }, Queued { id: 5, text: "third".into(), files: vec![], images: 0 }];
        let (handle, sent, model, _) = open(cx, vec![ChatInfo { queued: 2, queue, ..chat(1, ChatStatus::Working) }]);
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("first")], skipped: 0 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!((window.find("queued-4").label(), window.find("queued-5").label()), (Some("Queued · 2 files, 1 image"), Some("Queued")));
            assert_eq!(window.find("working").label(), Some("Working · 1s"));
            window.click("send-queued-4", cx);
            window.click("edit-queued-4", cx);
            window.click("remove-queued-5", cx);
        })
        .unwrap();
        let sent = sent.lock().unwrap();
        assert!(sent.contains(&ToServer::Unqueue { workspace: 1, id: 4, edit: true }) && sent.contains(&ToServer::Unqueue { workspace: 1, id: 5, edit: false }) && sent.contains(&ToServer::SendNow { workspace: 1, id: 4 }), "{sent:?}");
    }

    #[gpui_kit::test]
    fn answers_a_permission(cx: &mut TestAppContext) {
        let (handle, sent, model, _) = open(cx, vec![chat(1, ChatStatus::Waiting)]);
        let option = |id: &str, kind: &str| serde_json::from_value(json!({"optionId": id, "name": id, "kind": kind})).unwrap();
        let ask = Entry::Permission { request: 7, tool_call: serde_json::from_value(json!({"toolCallId": "t1", "title": "Run ls"})).unwrap(), options: vec![option("reject", "reject_once"), option("allow", "allow_once")] };
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![ask], skipped: 0 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("answer-7-reject").is_some());
            assert!(window.find("answer-7-allow").bounds().left() < window.find("answer-7-reject").bounds().left(), "allow comes first");
            window.click("answer-7-allow", cx);
        })
        .unwrap();
        assert!(sent.lock().unwrap().contains(&ToServer::Answer { workspace: 1, request: 7, option: Some("allow".into()) }));
        apply(cx, handle, &model, ToClient::ChatEntry { workspace: 1, entry: Entry::Answered { request: 7, option: Some("allow".into()) } });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("answer-7-allow").is_none() && window.try_find("answer-7-reject").is_none());
            assert_eq!(window.find("answer-7").label(), Some("allow"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn marks_a_chat_seen(cx: &mut TestAppContext) {
        let (handle, sent, _, _) = open(cx, vec![chat(1, ChatStatus::ToRead)]);
        let seen = || sent.lock().unwrap().iter().filter(|m| **m == ToServer::ChatSeen { workspace: 1 }).count();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        assert_eq!(seen(), 0, "not while the window is in the background");
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(seen(), 1);
    }

    #[test]
    fn decodes_base64() {
        for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            assert_eq!(unbase64(&transcript::base64(text.as_bytes())), text.as_bytes());
        }
    }

    #[gpui_kit::test]
    fn a_failed_chat_can_continue_in_a_new_session(cx: &mut TestAppContext) {
        let (handle, sent, _, _) = open(cx, vec![ChatInfo { error: Some("no resume".into()), ..chat(1, ChatStatus::Failed) }]);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("retry-chat").label(), Some("Retry"));
            window.click("new-session", cx);
        })
        .unwrap();
        assert!(sent.lock().unwrap().contains(&ToServer::NewSession { workspace: 1 }));
    }

    #[gpui_kit::test]
    fn says_how_many_earlier_messages_it_leaves_out(cx: &mut TestAppContext) {
        let (handle, _, model, _) = open(cx, vec![chat(1, ChatStatus::Quiet)]);
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("newest")], skipped: 3 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("skipped").label(), Some("3 earlier messages not shown"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_new_transcript_frees_the_old_images(cx: &mut TestAppContext) {
        let (handle, _, model, view) = open(cx, vec![chat(1, ChatStatus::Quiet)]);
        let image = transcript::Image { mime: "image/png".into(), data: transcript::base64(b"png") };
        let entries = vec![Entry::Prompt { text: "look".into(), images: vec![image], files: vec![] }];
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries, skipped: 0 });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        let shown = view.read_with(cx, |view, _| view.rows.iter().find_map(|row| if let Row::Images(images) = row { images.first().cloned() } else { None })).unwrap();
        assert!(cx.update(|cx| shown.is_asset_cached(cx)));
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries: vec![prompt("next")], skipped: 0 });
        assert!(!cx.update(|cx| shown.is_asset_cached(cx)));
    }

    #[gpui_kit::test]
    fn continues_a_read_only_chat(cx: &mut TestAppContext) {
        let (handle, sent, _, _) = open(cx, vec![ChatInfo { read_only: true, ..chat(1, ChatStatus::Quiet) }]);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("new-session").label(), Some("Continue in a new session"));
            window.click("new-session", cx);
        })
        .unwrap();
        assert!(sent.lock().unwrap().contains(&ToServer::NewSession { workspace: 1 }));
    }

    #[repr(C)]
    #[derive(Default)]
    struct MallocStats {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut MallocStats);
    }

    fn heap() -> usize {
        let mut stats = MallocStats::default();
        unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
        stats.size_in_use
    }

    const TYPESCRIPT: &str = r#"```typescript
import type { Request, Response } from "express";
type Result<T, E = Error> = { ok: true; value: T } | { ok: false; error: E };
export abstract class Repo<T extends { id: string }> {
  private readonly cache = new Map<string, T>();
  constructor(protected readonly table: string) {}
  abstract load(id: string): Promise<T | undefined>;
  async get(id: string): Promise<Result<T>> {
    const hit = this.cache.get(id) ?? (await this.load(id));
    if (!hit) return { ok: false, error: new Error(`no ${this.table} ${id}`) };
    return { ok: true, value: hit };
  }
}
export async function handler(req: Request, res: Response): Promise<void> {
  const { email, age = 18, ...rest } = req.body;
  res.json({ email, adult: age >= 18, re: /^\d{3}-\d+$/gi.test(email), rest });
}
```"#;

    #[gpui_kit::test]
    fn highlighting_a_language_keeps_little_memory(cx: &mut TestAppContext) {
        let (handle, _, model, _) = open(cx, vec![chat(1, ChatStatus::Quiet)]);
        let show = |cx: &mut TestAppContext, markdown: &str| {
            let entries = vec![Entry::Started { agent: "Claude".into(), session: "s1".into() }, prompt("go"), chunk(markdown)];
            apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries, skipped: 0 });
            for _ in 0..3 {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
                cx.run_until_parked();
            }
        };
        show(cx, "```\nwarm up\n```");
        let before = heap();
        show(cx, TYPESCRIPT);
        let kept = heap().saturating_sub(before);
        assert!(kept < 50 << 20, "a TypeScript block kept {} MB", kept >> 20);
    }
}
