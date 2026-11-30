use std::sync::Arc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::attachment::{Attachment, AttachmentGroup, AttachmentMedia};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Size, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, AppContext as _, ClipboardEntry, Context, Entity, ExternalPaths, FocusHandle, Focusable, Image, InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div, px, relative};
use pulpo_server::chats::Note;
use pulpo_server::transcript;

use crate::keys::FocusComposer;
use crate::model::Model;
use crate::theme;

pub struct NotesView {
    model: Entity<Model>,
    focus: FocusHandle,
    new: Entity<TextareaState>,
    images: Vec<Arc<Image>>,
    /// Decoded once per note, keyed by the note's images, whose allocation they keep alive.
    thumbs: Vec<(Arc<[transcript::Image]>, Vec<Option<Arc<Image>>>)>,
    /// The note's images from before the edit, for Escape to put back.
    editing: Option<(u64, Entity<TextareaState>, Arc<[transcript::Image]>, Subscription)>,
    scroll: ScrollHandle,
    seen: (Option<u64>, Option<Vec<Note>>),
    _subscriptions: [Subscription; 2],
}

impl NotesView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let new = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true).placeholder("Add a note"));
        let _subscriptions = [
            cx.observe_in(&model, window, |this, model, window, cx| {
                let m = model.read(cx);
                let seen = (m.current, m.current.and_then(|ws| m.notes.get(&ws)).cloned());
                if this.seen != seen {
                    if this.seen.0 != seen.0
                        && let Some((_, input, ..)) = this.editing.take()
                    {
                        this.keep_focus(&input, window, cx);
                    }
                    this.seen = seen;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&new, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.add(window, cx);
                }
            }),
        ];
        Self { model, focus: cx.focus_handle(), new, images: vec![], thumbs: vec![], editing: None, scroll: ScrollHandle::new(), seen: (None, None), _subscriptions }
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new.update(cx, |input, cx| input.focus(window, cx));
    }

    fn change(&mut self, change: impl FnOnce(&mut Vec<Note>), window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.model.read(cx).current else { return };
        if let Err(e) = self.model.update(cx, |m, cx| m.change_notes(workspace, change, cx)) {
            window.push_notification(Notification::error(format!("The notes can't be saved: {e}")), cx);
        }
    }

    /// Into the note `to`, or into the new note when None.
    fn attach(&mut self, to: Option<u64>, entries: &[ClipboardEntry], window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(images) = crate::composer::images(entries, window, cx) else { return false };
        match to {
            None => self.images.extend(images),
            Some(id) => {
                let added: Vec<_> = images.iter().map(|image| crate::chat_view::encode(image)).collect();
                self.change(|notes| notes.iter_mut().filter(|n| n.id == id).for_each(|n| n.images = n.images.iter().chain(&added).cloned().collect()), window, cx);
            }
        }
        cx.notify();
        true
    }

    fn remove_image(&mut self, id: u64, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let editing = self.editing.as_ref().is_some_and(|(editing, ..)| *editing == id);
        self.change(
            |notes| {
                let Some(at) = notes.iter().position(|n| n.id == id) else { return };
                let note = &mut notes[at];
                note.images = note.images.iter().enumerate().filter(|(i, _)| *i != ix).map(|(_, image)| image.clone()).collect();
                if note.text.is_empty() && note.images.is_empty() && !editing {
                    notes.remove(at);
                }
            },
            window,
            cx,
        );
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.new.read(cx).value().trim().to_string();
        if text.is_empty() && self.images.is_empty() {
            return;
        }
        let attached = std::mem::take(&mut self.images);
        let images = attached.iter().map(|image| crate::chat_view::encode(image)).collect();
        self.change(
            |notes| {
                let id = notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
                notes.insert(0, Note { id, text, images, in_prompt: false });
            },
            window,
            cx,
        );
        attached.into_iter().for_each(|image| image.remove_asset(cx));
        self.new.update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn edit(&mut self, note: &Note, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 12).submit_on_enter(true));
        input.update(cx, |input, cx| {
            input.set_value(note.text.clone(), window, cx);
            input.set_selected_range(note.text.len()..note.text.len(), cx);
            input.focus(window, cx);
        });
        let id = note.id;
        let done = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur) && this.editing.as_ref().is_some_and(|(editing, ..)| *editing == id) {
                this.save(window, cx);
            }
        });
        self.editing = Some((id, input, note.images.clone(), done));
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input, ..)) = self.editing.take() else { return };
        self.keep_focus(&input, window, cx);
        let text = input.read(cx).value().trim().to_string();
        self.change(
            |notes| match notes.iter().position(|n| n.id == id) {
                Some(ix) if text.is_empty() && notes[ix].images.is_empty() => _ = notes.remove(ix),
                Some(ix) => notes[ix].text = text,
                None => {}
            },
            window,
            cx,
        );
    }

    /// A focused input that goes away would leave actions like FocusComposer nowhere to go.
    fn keep_focus(&self, input: &Entity<TextareaState>, window: &mut Window, cx: &mut Context<Self>) {
        if input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    fn to_prompt(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.change(|notes| notes.iter_mut().filter(|n| n.id == id).for_each(|n| n.in_prompt = true), window, cx);
        window.dispatch_action(Box::new(FocusComposer), cx);
    }

    fn delete(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.model.read(cx).current else { return };
        let model = self.model.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let model = model.clone();
            alert
                .title(theme::dialog_title("Delete this note?"))
                .centered()
                .on_ok(move |_, window, cx| {
                    if let Err(e) = model.update(cx, |m, cx| m.change_notes(workspace, |notes| notes.retain(|n| n.id != id), cx)) {
                        window.push_notification(Notification::error(format!("The notes can't be saved: {e}")), cx);
                    }
                    true
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("cancel-delete-note").cursor_pointer().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("confirm-delete-note").cursor_pointer().danger().label("Delete"))),
                )
        });
    }

    fn card(&self, note: &Note, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, muted) = (note.id, cx.theme().muted_foreground);
        let group = SharedString::from(format!("note-{id}"));
        let editing = self.editing.as_ref().filter(|(editing, ..)| *editing == id);
        let thumbs = self.thumbs.iter().find(|(images, _)| Arc::ptr_eq(images, &note.images)).map(|(_, thumbs)| {
            h_flex().flex_wrap().gap_2().children(thumbs.iter().enumerate().filter_map(|(ix, image)| {
                Some(Attachment::new().id(SharedString::from(format!("note-{id}-image-{ix}"))).with_size(Size::Size(theme::icon_size())).media(AttachmentMedia::new().src(image.clone()?)).on_remove(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.remove_image(id, ix, window, cx);
                })))
            }))
        });
        let card = v_flex()
            .id(group.clone())
            .test_support()
            .aria_label(crate::composer::note_title(note))
            .group(group.clone())
            .gap_1()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::raised())
            .bg(theme::raised())
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().accent))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.attach(Some(id), &[ClipboardEntry::ExternalPaths(paths.clone())], window, cx);
            }));
        if let Some((_, input, ..)) = editing {
            let focused = input.focus_handle(cx).is_focused(window);
            let this = cx.entity().downgrade();
            // The input pads its text by 10px across and 8px down; 1.6 is the Markdown view's line height.
            return theme::focus_outline(card, focused, window, cx)
                .px(px(2.))
                .on_action(cx.listener(|this, _: &Escape, window, cx| {
                    if let Some((id, input, images, _)) = this.editing.take() {
                        this.keep_focus(&input, window, cx);
                        this.change(|notes| notes.iter_mut().filter(|n| n.id == id).for_each(|n| n.images = images.clone()), window, cx);
                    }
                    cx.notify();
                }))
                .child(
                    Textarea::new(input)
                        .appearance(false)
                        .cursor_text()
                        .text_size(theme::text())
                        .line_height(relative(1.6))
                        .on_paste(move |item, window, cx| this.update(cx, |this, cx| this.attach(Some(id), item.entries(), window, cx)).unwrap_or(false)),
                )
                .children(thumbs.map(|thumbs| thumbs.px(px(10.)).pb_2()));
        }
        let button = |name: &str, icon: Icon, tooltip: &'static str| theme::icon_button(SharedString::from(format!("{name}-note-{id}")), icon.text_color(muted)).tooltip(tooltip);
        let clicked = note.clone();
        card.px_3()
            .py_2()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.edit(&clicked, window, cx)))
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .when(!note.text.is_empty(), |el| el.child(TextView::markdown(SharedString::from(format!("note-text-{id}")), note.text.clone())))
                            .children(thumbs),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                            .when(!note.in_prompt, |el| {
                                el.child(button("prompt", Icon::new(LucideIcon::CornerDownLeft), "Add to prompt").on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.to_prompt(id, window, cx);
                                })))
                            })
                            .child(button("workspace", Icon::empty().path("worktree.svg"), "New workspace").on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.model.update(cx, |m, cx| {
                                    (m.from_note, m.new_workspace) = (m.current.map(|ws| (ws, id)), true);
                                    cx.notify();
                                });
                            })))
                            .child(button("delete", Icon::new(IconName::Close), "Delete").on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.delete(id, window, cx);
                            }))),
                    ),
            )
            .when(note.in_prompt, |el| el.child(div().text_color(muted).child("Added to prompt")))
    }
}

impl Focusable for NotesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NotesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex().size_full().track_focus(&self.focus).text_size(theme::text());
        let Some(workspace) = self.model.read(cx).current else { return root };
        let notes = match self.model.update(cx, |m, _| m.notes(workspace).map(|notes| notes.clone())) {
            Ok(notes) => notes,
            Err(e) => return root.child(div().p_3().text_color(cx.theme().danger).child(format!("The notes can't be read: {e}"))),
        };
        self.thumbs.retain(|(images, thumbs)| {
            let kept = notes.iter().any(|note| Arc::ptr_eq(&note.images, images));
            if !kept {
                thumbs.iter().flatten().for_each(|image| image.clone().remove_asset(cx));
            }
            kept
        });
        for note in notes.iter().filter(|note| !note.images.is_empty()) {
            if !self.thumbs.iter().any(|(images, _)| Arc::ptr_eq(images, &note.images)) {
                self.thumbs.push((note.images.clone(), note.images.iter().map(crate::chat_view::decode).collect()));
            }
        }
        let list = if notes.is_empty() {
            theme::empty_state("notes-empty", Icon::new(LucideIcon::NotebookPen), "No notes", "Jot down what to do later, then add it to a prompt.", cx).into_any_element()
        } else {
            let cards: Vec<_> = notes.iter().map(|note| self.card(note, window, cx)).collect();
            div().id("notes-list").test_support().size_full().overflow_y_scroll().track_scroll(&self.scroll).px_2().pt_1().pb_2().child(v_flex().gap_2().children(cards)).into_any_element()
        };
        let attached = self.images.iter().enumerate().map(|(ix, image)| {
            Attachment::new().id(SharedString::from(format!("note-image-{ix}"))).with_size(Size::Size(theme::icon_size())).media(AttachmentMedia::new().src(image.clone())).on_remove(cx.listener(move |this, _, _, cx| {
                this.images.remove(ix).remove_asset(cx);
                cx.notify();
            }))
        });
        let this = cx.entity().downgrade();
        let input = v_flex()
            .id("notes-input")
            .test_support()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().accent))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach(None, &[ClipboardEntry::ExternalPaths(paths.clone())], window, cx);
            }))
            .when(!self.images.is_empty(), |el| el.child(AttachmentGroup::new("note-images").children(attached)))
            .child(Textarea::new(&self.new).cursor_text().on_paste(move |item, window, cx| this.update(cx, |this, cx| this.attach(None, item.entries(), window, cx)).unwrap_or(false)));
        // The list's top padding leaves room for the focus outline of the first card.
        root.child(input).child(div().flex_1().min_h_0().child(list))
    }
}
