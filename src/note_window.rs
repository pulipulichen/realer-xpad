//! A single sticky note window.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::{App, AppInner};
use crate::canvas::Canvas;
use crate::drawing::{Drawing, INK_COLORS, SHAPES, WIDTHS};
use crate::editor::{MarkdownEditor, TEXT_INSET, TEXT_TOP};
use crate::store::{COLORS, MIN_NOTE_SIZE, Note, save_image};
use crate::theme::{self, PALETTE, swatch};

const SAVE_DELAY: Duration = Duration::from_millis(500);
const PLASMA_PLACEMENT_TIME: Duration = Duration::from_millis(250);

/// The always-visible tool row: (tool, icon, tooltip). `"shape"` stands for
/// whichever shape is chosen.
const TOOL_ROW: [(&str, &str, &str); 5] = [
    ("text", "rx-text-symbolic", "Text (T)"),
    ("pen", "rx-pen-symbolic", "Pen (P)"),
    ("highlighter", "rx-highlighter-symbolic", "Highlighter (H)"),
    ("shape", "rx-rect-symbolic", "Shapes (S)"),
    ("eraser", "rx-eraser-symbolic", "Eraser (E)"),
];

fn shape_icon(shape: &str) -> &'static str {
    match shape {
        "line" => "rx-line-symbolic",
        "arrow" => "rx-arrow-symbolic",
        "ellipse" => "rx-ellipse-symbolic",
        _ => "rx-rect-symbolic",
    }
}

fn shape_name(shape: &str) -> &'static str {
    match shape {
        "line" => "Line",
        "arrow" => "Arrow",
        "ellipse" => "Ellipse",
        _ => "Rectangle",
    }
}

fn ink_name(color: &str) -> &'static str {
    match color {
        "ink" => "Auto",
        "#e5484d" => "Red",
        "#3e63dd" => "Blue",
        "#30a46c" => "Green",
        "#f76b15" => "Orange",
        _ => "Purple",
    }
}

fn note_btn<W: IsA<gtk::Widget>>(widget: W, reveal: bool) -> W {
    widget.add_css_class("note-btn");
    // Keep keyboard focus in the note, so typing and Ctrl+Z work after a click.
    widget.set_focus_on_click(false);
    if reveal {
        widget.add_css_class("reveal");
    }
    widget
}

fn button(icon: &str, tooltip: &str, reveal: bool) -> gtk::Button {
    let button = note_btn(
        gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).valign(gtk::Align::Center).build(),
        reveal,
    );
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

fn toggle(icon: &str, tooltip: &str, reveal: bool) -> gtk::ToggleButton {
    note_btn(
        gtk::ToggleButton::builder().icon_name(icon).tooltip_text(tooltip).valign(gtk::Align::Center).build(),
        reveal,
    )
}

fn ink_class(color: &str) -> String {
    format!("ink-{}", color.trim_start_matches('#'))
}

fn is_dark() -> bool {
    adw::StyleManager::default().is_dark()
}

pub struct Inner {
    pub window: adw::ApplicationWindow,
    pub note: Rc<RefCell<Note>>,
    app: Weak<AppInner>,
    pub editor: MarkdownEditor,
    pub canvas: Canvas,
    /// The text with the drawing layer on top.
    pub body: gtk::Overlay,
    pub pin_btn: gtk::ToggleButton,
    pub tool_bar: gtk::Box,
    pub placeholder: gtk::Label,
    resize_generation: std::cell::Cell<u32>,
    toast: adw::ToastOverlay,
    pub undo_btn: gtk::Button,
    pub redo_btn: gtk::Button,
    /// Text, pen, highlighter, shape and eraser, in the tool row.
    pub tool_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    pub shape_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    pub swatch_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    pub color_btn: gtk::MenuButton,
    pub ink_btn: gtk::MenuButton,
    /// The selected tool (`"text"`, a freehand tool, `"shape"` or `"eraser"`).
    tool: RefCell<&'static str>,
    /// The drawing tool Ctrl+D switches to, and the chosen shape.
    last_draw_tool: RefCell<&'static str>,
    shape: RefCell<&'static str>,
    ink_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    width_buttons: Vec<(f64, gtk::ToggleButton)>,
    clear_btn: gtk::Button,
    close_btn: gtk::Button,
    ink_dot: gtk::Box,
    shape_btn: gtk::ToggleButton,
    save_id: RefCell<Option<glib::SourceId>>,
    /// A picture was changed since the text was: undo is for pictures.
    pictures_edited: std::cell::Cell<bool>,
}

#[derive(Clone)]
pub struct NoteWindow(Rc<Inner>);

impl std::ops::Deref for NoteWindow {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl NoteWindow {
    pub fn new(app: &App, note: Rc<RefCell<Note>>) -> Self {
        let (id, width, height, strokes, pictures, pinned) = {
            let n = note.borrow();
            (n.id.clone(), n.width, n.height, n.strokes.clone(), n.pictures.clone(), n.pinned)
        };
        let window = adw::ApplicationWindow::builder()
            .application(app.adw())
            .default_width(width)
            .default_height(height)
            .build();
        window.set_size_request(MIN_NOTE_SIZE.0, MIN_NOTE_SIZE.1); // room for the tool row
        window.add_css_class("note");
        // Unique initial title so the compositor (Hyprland) can identify us.
        window.set_title(Some(&initial_title(&id)));

        // Header: drag handle with controls that fade in on hover.
        let start = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let new_btn = button("list-add-symbolic", "New note (Ctrl+N)", true);
        new_btn.set_action_name(Some("win.new-note-beside"));
        start.append(&new_btn);
        let swatch_grid = gtk::FlowBox::builder()
            .max_children_per_line(4)
            .min_children_per_line(4)
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        swatch_grid.add_css_class("swatch-grid");
        let mut swatch_buttons = Vec::new();
        let mut group: Option<gtk::ToggleButton> = None;
        for (name, light, _) in PALETTE {
            let btn = gtk::ToggleButton::builder().tooltip_text(light.label).build();
            btn.set_group(group.as_ref());
            group.get_or_insert_with(|| btn.clone());
            btn.add_css_class("swatch");
            btn.add_css_class(name);
            swatch_grid.append(&btn);
            swatch_buttons.push((name, btn));
        }
        // A dot made of all note colours reads as "colour" more clearly than an eyedropper.
        let palette_dot = gtk::Box::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        palette_dot.add_css_class("palette-dot");
        let color_btn = note_btn(
            gtk::MenuButton::builder()
                .child(&palette_dot)
                .tooltip_text("Note colour")
                .valign(gtk::Align::Center)
                .popover(&gtk::Popover::builder().child(&swatch_grid).build())
                .build(),
            true,
        );
        start.append(&color_btn);
        for (icon, label, action) in [
            ("edit-find-symbolic", "Find and replace (Ctrl+F)", "win.find-toggle"),
            ("edit-copy-symbolic", "Copy all", "win.copy-all"),
            ("view-restore-symbolic", "Reset to default note size", "win.reset-size"),
        ] {
            let control = button(icon, label, true);
            control.set_action_name(Some(action));
            start.append(&control);
        }

        let end = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let hyprland = app.hypr().is_some();
        let can_pin = app.can_pin();
        let pin_hint = if hyprland { "Keep on top, on every workspace" } else { "Keep on top" };
        let pin_btn = toggle("rx-pin-symbolic", pin_hint, true);
        pin_btn.set_visible(can_pin);
        pin_btn.set_active(pinned);
        end.append(&pin_btn);
        let menu = menu(can_pin, &pin_btn);
        let menu_btn = note_btn(
            gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text("Menu")
                .valign(gtk::Align::Center)
                .menu_model(&menu)
                .build(),
            true,
        );
        end.append(&menu_btn);
        let close_btn = button("window-close-symbolic", "Close note (Ctrl+W)", true);
        end.append(&close_btn);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.append(&start);
        header.append(&gtk::Box::builder().hexpand(true).build());
        header.append(&end);
        header.add_css_class("note-header");
        let handle = gtk::WindowHandle::builder().child(&header).build();

        // Body: text editor with the drawing layer on top.
        let editor = MarkdownEditor::new();
        let canvas = Canvas::new(Drawing::new(strokes, pictures));
        canvas.set_dir(&app.store_dir());
        let placeholder = gtk::Label::builder()
            .label("Start typing…")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(TEXT_INSET)
            .margin_top(TEXT_TOP)
            .can_target(false)
            .build();
        placeholder.add_css_class("placeholder");

        // The tool row, always visible: text, the drawing tools, ink, undo/redo.
        let bar = gtk::Box::builder().spacing(1).halign(gtk::Align::Center).build();
        bar.add_css_class("tool-bar");
        bar.set_visible(false);
        let mut tool_buttons = Vec::new();
        let mut group: Option<gtk::ToggleButton> = None;
        let shape_list =
            gtk::Box::builder().spacing(2).margin_top(4).margin_bottom(4).margin_start(4).margin_end(4).build();
        let mut shape_buttons = Vec::new();
        let mut shape_group: Option<gtk::ToggleButton> = None;
        for shape in SHAPES {
            let btn = toggle(shape_icon(shape), shape_name(shape), false);
            btn.set_group(shape_group.as_ref());
            shape_group.get_or_insert_with(|| btn.clone());
            shape_list.append(&btn);
            shape_buttons.push((shape, btn));
        }
        let shape_menu = note_btn(
            gtk::MenuButton::builder()
                .icon_name("pan-down-symbolic")
                .tooltip_text("Choose a shape")
                .valign(gtk::Align::Center)
                .popover(&gtk::Popover::builder().child(&shape_list).build())
                .build(),
            false,
        );
        shape_menu.add_css_class("split-arrow");
        let mut shape_btn = None;
        for (tool, icon, tooltip) in TOOL_ROW {
            let btn = toggle(icon, tooltip, false);
            btn.set_group(group.as_ref());
            group.get_or_insert_with(|| btn.clone());
            bar.append(&btn);
            if tool == "shape" {
                btn.add_css_class("split-main");
                bar.append(&shape_menu);
                shape_btn = Some(btn.clone());
            }
            tool_buttons.push((tool, btn));
        }
        let shape_btn = shape_btn.expect("a shape tool");
        bar.append(&gtk::Separator::new(gtk::Orientation::Vertical));

        let ink_dot = gtk::Box::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        ink_dot.add_css_class("ink-dot");
        ink_dot.add_css_class("ink-ink");
        let ink_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let inks = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mut ink_buttons = Vec::new();
        let mut group: Option<gtk::ToggleButton> = None;
        for color in INK_COLORS {
            let btn = gtk::ToggleButton::builder().tooltip_text(ink_name(color)).build();
            btn.set_group(group.as_ref());
            group.get_or_insert_with(|| btn.clone());
            btn.add_css_class("ink");
            btn.add_css_class(&ink_class(color));
            inks.append(&btn);
            ink_buttons.push((color, btn));
        }
        ink_buttons[0].1.set_active(true);
        ink_box.append(&inks);
        let sizes = gtk::Box::builder().spacing(6).homogeneous(true).build();
        let mut width_buttons = Vec::new();
        let mut group: Option<gtk::ToggleButton> = None;
        for (width, label) in WIDTHS.iter().zip(["Fine", "Medium", "Bold"]) {
            let btn = gtk::ToggleButton::with_label(label);
            btn.set_group(group.as_ref());
            group.get_or_insert_with(|| btn.clone());
            btn.set_active(*width == canvas.width.get());
            sizes.append(&btn);
            width_buttons.push((*width, btn));
        }
        ink_box.append(&sizes);
        let clear_btn = gtk::Button::with_label("Clear Drawing");
        clear_btn.add_css_class("destructive-action");
        ink_box.append(&clear_btn);
        let ink_btn = note_btn(
            gtk::MenuButton::builder()
                .child(&ink_dot)
                .tooltip_text("Ink colour & size")
                .valign(gtk::Align::Center)
                .popover(&gtk::Popover::builder().child(&ink_box).build())
                .build(),
            false,
        );
        bar.append(&ink_btn);
        bar.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let undo_btn = button("edit-undo-symbolic", "Undo (Ctrl+Z)", false);
        let redo_btn = button("edit-redo-symbolic", "Redo (Ctrl+Shift+Z)", false);
        bar.append(&undo_btn);
        bar.append(&redo_btn);

        let body = gtk::Overlay::builder().child(editor.widget()).vexpand(true).build();
        body.add_overlay(&placeholder);
        body.add_overlay(&canvas.area);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&handle);
        content.append(&body);
        content.append(&bar);
        let toast = adw::ToastOverlay::new();
        toast.set_child(Some(&content));
        window.set_content(Some(&toast));

        let win = NoteWindow(Rc::new(Inner {
            window,
            note,
            app: Rc::downgrade(&app.0),
            editor,
            canvas,
            body,
            pin_btn,
            tool_bar: bar,
            placeholder,
            resize_generation: Default::default(),
            toast,
            undo_btn,
            redo_btn,
            tool_buttons,
            shape_buttons,
            swatch_buttons,
            color_btn,
            ink_btn,
            tool: RefCell::new("text"),
            last_draw_tool: RefCell::new("pen"),
            shape: RefCell::new("rect"),
            ink_buttons,
            width_buttons,
            clear_btn,
            close_btn,
            ink_dot,
            shape_btn,
            save_id: RefCell::default(),
            pictures_edited: Default::default(),
        }));

        let (text, mode) = {
            let n = win.note.borrow();
            (n.text.clone(), n.mode.clone())
        };
        win.editor.set_text(&text);
        win.apply_color();
        if let Some(index) = win.text_scale_index() {
            win.window.add_css_class(&theme::note_text_scale_class(index));
        }
        win.shape_buttons[2].1.set_active(true); // rectangle
        win.set_tool(if mode == "draw" { "pen" } else { "text" }, true);
        if !text.trim().is_empty() {
            win.editor.show_read();
        }
        win.update_undo_buttons();
        win.connect_signals(can_pin);
        win
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    fn app(&self) -> Option<App> {
        self.app.upgrade().map(App)
    }

    pub fn id(&self) -> String {
        self.note.borrow().id.clone()
    }

    pub fn initial_title(&self) -> String {
        initial_title(&self.id())
    }

    /// Wire a signal handler that receives this window (if it still exists).
    fn bind<F: Fn(&NoteWindow) + 'static>(&self, f: F) -> impl Fn() + 'static {
        let weak = self.weak();
        move || {
            if let Some(inner) = weak.upgrade() {
                f(&NoteWindow(inner));
            }
        }
    }

    fn connect_signals(&self, can_pin: bool) {
        let on = |f: fn(&NoteWindow)| self.bind(f);

        let cb = on(NoteWindow::on_text_changed);
        self.editor.connect_changed(cb);
        let cb = on(NoteWindow::on_drawing_changed);
        self.canvas.connect_changed(cb);

        let cb = on(NoteWindow::on_pin_toggled);
        self.pin_btn.connect_toggled(move |_| cb());
        let cb = on(NoteWindow::hide_note);
        self.close_btn.connect_clicked(move |_| cb());

        for (name, btn) in &self.swatch_buttons {
            let name = *name;
            let cb = self.bind(move |w: &NoteWindow| w.on_swatch(name));
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    cb();
                }
            });
        }
        for (tool, btn) in &self.tool_buttons {
            let tool = *tool;
            let cb = self.bind(move |w: &NoteWindow| {
                if *w.tool.borrow() != tool {
                    w.set_tool(tool, false);
                }
            });
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    cb();
                }
            });
        }
        for (shape, btn) in &self.shape_buttons {
            let shape = *shape;
            let cb = self.bind(move |w: &NoteWindow| w.choose_shape(shape));
            // `clicked`, not `toggled`: picking the shape that's already
            // selected must still switch to the shape tool.
            btn.connect_clicked(move |b| {
                cb();
                if let Some(popover) = b.ancestor(gtk::Popover::static_type()) {
                    popover.downcast::<gtk::Popover>().unwrap().popdown();
                }
            });
        }
        for (color, btn) in &self.ink_buttons {
            let color = *color;
            let cb = self.bind(move |w: &NoteWindow| w.set_ink(color));
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    cb();
                }
            });
        }
        for (width, btn) in &self.width_buttons {
            let width = *width;
            let cb = self.bind(move |w: &NoteWindow| w.canvas.width.set(width));
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    cb();
                }
            });
        }
        let cb = on(|w| w.canvas.clear());
        self.clear_btn.connect_clicked(move |_| cb());
        let cb = on(NoteWindow::undo);
        self.undo_btn.connect_clicked(move |_| cb());
        let cb = on(NoteWindow::redo);
        self.redo_btn.connect_clicked(move |_| cb());
        let cb = on(NoteWindow::update_undo_buttons);
        self.editor.buffer.connect_can_undo_notify(move |_| cb());
        let cb = on(NoteWindow::update_undo_buttons);
        self.editor.buffer.connect_can_redo_notify(move |_| cb());

        let cb = on(NoteWindow::apply_color);
        adw::StyleManager::default().connect_dark_notify(move |_| cb());

        // Closing from the compositor (e.g. Super+Q) hides the note instead of
        // destroying it; it can be reopened from the notes manager.
        let cb = on(NoteWindow::hide_note);
        self.window.connect_close_request(move |_| {
            cb();
            glib::Propagation::Stop
        });
        let cb = on(NoteWindow::on_active_changed);
        self.window.connect_is_active_notify(move |_| cb());

        let hover = gtk::EventControllerMotion::new();
        let window = self.window.downgrade();
        hover.connect_enter(move |_, _, _| {
            if let Some(w) = window.upgrade() {
                w.add_css_class("hover");
            }
        });
        let window = self.window.downgrade();
        hover.connect_leave(move |_| {
            if let Some(w) = window.upgrade() {
                w.remove_css_class("hover");
            }
        });
        self.window.add_controller(hover);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.weak();
        keys.connect_key_pressed(move |_, key, _, state| {
            if weak.upgrade().is_some_and(|inner| NoteWindow(inner).on_key(key, state)) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.window.add_controller(keys);

        self.connect_pictures();
        if can_pin {
            let action = gio::SimpleAction::new("pin-to-top", None);
            let button = self.pin_btn.downgrade();
            action.connect_activate(move |_, _| {
                if let Some(button) = button.upgrade() {
                    button.set_active(!button.is_active());
                }
            });
            self.window.add_action(&action);
        } else {
            let action = gio::SimpleAction::new("pin-to-top", None);
            action.set_enabled(false);
            self.window.add_action(&action);
        }

        for (name, f) in [
            ("delete", NoteWindow::confirm_delete as fn(&NoteWindow)),
            ("close", NoteWindow::hide_note),
            ("toggle-draw", NoteWindow::toggle_draw),
            ("toggle-read", NoteWindow::toggle_read),
            ("text-smaller", |w| w.step_text_size(false)),
            ("text-larger", |w| w.step_text_size(true)),
            ("new-note-beside", |w| {
                if let Some(app) = w.app() {
                    app.new_note_beside(w);
                }
            }),
            ("find-toggle", |w| w.open_search()),
            ("find", |w| w.open_search()),
            ("find-prev", |w| w.with_search(|d| d.navigate(false))),
            ("find-next", |w| w.with_search(|d| d.navigate(true))),
            ("find-close", |w| w.close_search(true)),
            ("replace-one", |w| w.with_search(|d| d.replace(false))),
            ("replace-all", |w| w.with_search(|d| d.replace(true))),
            ("copy-all", NoteWindow::copy_all),
            ("reset-size", NoteWindow::reset_size),
            ("text-reset", NoteWindow::reset_text_size),
            ("cleanup-open", |w| w.open_cleanup()),
            ("copy-image", NoteWindow::copy_picture),
            ("reset-image", |w| w.canvas.reset_selected()),
            ("delete-image", |w| w.canvas.delete_selected()),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let cb = on(f);
            action.connect_activate(move |_, _| cb());
            self.window.add_action(&action);
        }
    }

    /// Pictures are picked up with the text tool. The body sees presses before
    /// the text and takes those on a picture; over one, the drawing layer also
    /// takes the pointer, for its cursor.
    fn connect_pictures(&self) {
        // Before the text view sees the pointer, and also when it comes in.
        let motion = gtk::EventControllerMotion::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = self.weak();
        motion.connect_motion(move |_, x, y| {
            if let Some(w) = weak.upgrade().map(NoteWindow) {
                w.hover_picture(x, y);
            }
        });
        let weak = self.weak();
        motion.connect_enter(move |_, x, y| {
            if let Some(w) = weak.upgrade().map(NoteWindow) {
                w.hover_picture(x, y);
            }
        });
        self.body.add_controller(motion);

        // A press beside the selected picture unselects it, and the text gets it.
        let drag = gtk::GestureDrag::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = self.weak();
        drag.connect_drag_begin(move |g, x, y| {
            let Some(w) = weak.upgrade().map(NoteWindow) else { return };
            if w.tool() != "text" {
                g.set_state(gtk::EventSequenceState::Denied); // the drawing layer draws, on pictures too
                return;
            }
            if w.canvas.grab_at(x, y).is_some() {
                g.set_state(gtk::EventSequenceState::Claimed);
                w.canvas.begin(x, y, 1.0, false);
            } else {
                g.set_state(gtk::EventSequenceState::Denied);
                w.canvas.select(None);
            }
        });
        let weak = self.weak();
        drag.connect_drag_update(move |g, dx, dy| {
            if let Some(w) = weak.upgrade().map(NoteWindow)
                && w.canvas.grabbing()
            {
                let (x, y) = g.start_point().unwrap_or_default();
                w.canvas.snap.set(g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK));
                w.canvas.update(x + dx, y + dy, 1.0);
            }
        });
        let weak = self.weak();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(w) = weak.upgrade().map(NoteWindow)
                && w.canvas.grabbing()
            {
                w.canvas.end();
            }
        });
        self.body.add_controller(drag);

        let menu_click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = self.weak();
        menu_click.connect_pressed(move |g, _, x, y| {
            if let Some(w) = weak.upgrade().map(NoteWindow)
                && w.picture_menu(x, y)
            {
                g.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.body.add_controller(menu_click);

        let drop_target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop_target.set_types(&[gdk::FileList::static_type(), gdk::Texture::static_type()]);
        // Before the text view, which would take a file as its path.
        drop_target.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.weak();
        drop_target.connect_drop(move |_, value, x, y| {
            let Some(w) = weak.upgrade().map(NoteWindow) else { return false };
            if let Ok(files) = value.get::<gdk::FileList>() {
                w.add_picture_files(&files.files(), Some((x, y)))
            } else if let Ok(texture) = value.get::<gdk::Texture>() {
                w.add_picture(&texture, Some((x, y)))
            } else {
                false
            }
        });
        self.body.add_controller(drop_target);
    }

    // -- pictures -------------------------------------------------------

    fn hover_picture(&self, x: f64, y: f64) {
        if self.tool() != "text" {
            return;
        }
        let grab = self.canvas.grab_at(x, y);
        let over = grab.is_some() || self.canvas.grabbing();
        if over != self.canvas.area.can_target() {
            self.canvas.area.set_can_target(over);
        }
        if let Some(grab) = grab {
            self.canvas.area.set_cursor_from_name(Some(self.canvas.cursor_for(grab)));
        }
    }

    /// Right-click on a picture: select it and offer what can be done with it.
    fn picture_menu(&self, x: f64, y: f64) -> bool {
        if self.tool() != "text" {
            return false;
        }
        let Some(picture) = self.canvas.drawing.borrow().picture_at(x, y).cloned() else { return false };
        if self.canvas.selected().is_none_or(|p| !p.contains(x, y)) {
            self.canvas.select(Some(picture.id));
        }
        let menu = gio::Menu::new();
        let section = gio::Menu::new();
        let item = gio::MenuItem::new(Some("Copy Image"), Some("win.copy-image"));
        item.set_attribute_value("accel", Some(&"<Control>c".to_variant()));
        section.append_item(&item);
        section.append(Some("Reset Size & Rotation"), Some("win.reset-image"));
        menu.append_section(None, &section);
        let item = gio::MenuItem::new(Some("Delete Image"), Some("win.delete-image"));
        item.set_attribute_value("accel", Some(&"Delete".to_variant()));
        menu.append_item(&item);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.canvas.area);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent()); // after its action ran
        });
        popover.popup();
        true
    }

    fn copy_picture(&self) {
        let Some(picture) = self.canvas.selected() else { return };
        match gdk::Texture::from_filename(self.canvas.picture_path(&picture)) {
            Ok(texture) => self.window.clipboard().set_texture(&texture),
            Err(err) => eprintln!("realer-xpad: can't copy {}: {err}", picture.file),
        }
    }

    /// Save `texture` with the notes and put it on the note, selected, with the
    /// text tool so it can be moved straight away.
    pub fn add_picture(&self, texture: &gdk::Texture, at: Option<(f64, f64)>) -> bool {
        let Some(app) = self.app() else { return false };
        let name = match save_image(&app.store_dir(), &texture.save_to_png_bytes()) {
            Ok(name) => name,
            Err(err) => {
                eprintln!("realer-xpad: can't save the image: {err}");
                return false;
            }
        };
        if self.tool() != "text" {
            self.set_tool("text", false);
        }
        self.canvas.insert_picture(&name, at)
    }

    /// Image files, dropped or pasted; other files are left alone.
    pub fn add_picture_files(&self, files: &[gio::File], at: Option<(f64, f64)>) -> bool {
        let mut added = false;
        for (i, file) in files.iter().enumerate() {
            if let Ok(texture) = gdk::Texture::from_file(file) {
                let at = at.map(|(x, y)| (x + 20.0 * i as f64, y + 20.0 * i as f64));
                added |= self.add_picture(&texture, at);
            }
        }
        added
    }

    /// Ctrl+V: a picture on the clipboard, or image files copied in a file
    /// manager, go on the note. False to paste as usual.
    fn paste_picture(&self) -> bool {
        let clipboard = self.window.clipboard();
        let formats = clipboard.formats().union_deserialize_types();
        let text = formats.contain_mime_type("text/plain") || formats.contain_mime_type("text/plain;charset=utf-8");
        if formats.contains_type(gdk::FileList::static_type()) {
            let weak = self.weak();
            clipboard.read_value_async(
                gdk::FileList::static_type(),
                glib::Priority::DEFAULT,
                None::<&gio::Cancellable>,
                move |value| {
                    let Some(w) = weak.upgrade().map(NoteWindow) else { return };
                    let files =
                        value.ok().and_then(|v| v.get::<gdk::FileList>().ok()).map(|f| f.files()).unwrap_or_default();
                    if !w.add_picture_files(&files, None) {
                        w.paste_text();
                    }
                },
            );
            return true;
        }
        if !formats.contains_type(gdk::Texture::static_type()) || text {
            return false;
        }
        let weak = self.weak();
        clipboard.read_texture_async(None::<&gio::Cancellable>, move |texture| {
            if let (Some(w), Ok(Some(texture))) = (weak.upgrade().map(NoteWindow), texture) {
                w.add_picture(&texture, None);
            }
        });
        true
    }

    /// What Ctrl+V does without a picture.
    fn paste_text(&self) {
        if self.tool() != "text" {
            return;
        }
        if self.editor.reading() {
            self.editor.paste_in_read();
        } else {
            self.editor.edit_view.emit_paste_clipboard();
        }
    }

    /// Keys for the selected picture. False for keys that aren't for it.
    fn picture_key(&self, key: gdk::Key, ctrl: bool) -> bool {
        use gdk::Key;
        match key {
            Key::Delete | Key::BackSpace | Key::KP_Delete => self.canvas.delete_selected(),
            Key::Escape => self.canvas.select(None),
            Key::c | Key::C if ctrl => self.copy_picture(),
            Key::x | Key::X if ctrl => {
                self.copy_picture();
                self.canvas.delete_selected();
            }
            _ => return false,
        }
        true
    }

    // -- colours --------------------------------------------------------

    fn apply_color(&self) {
        let dark = is_dark();
        let color = self.note.borrow().color.clone();
        for name in COLORS {
            self.window.remove_css_class(name);
        }
        self.window.add_css_class(&color);
        for widget in std::iter::once(self.window.upcast_ref::<gtk::Widget>())
            .chain(self.swatch_buttons.iter().map(|(_, b)| b.upcast_ref::<gtk::Widget>()))
        {
            if dark {
                widget.add_css_class("dark");
            } else {
                widget.remove_css_class("dark");
            }
        }
        self.editor.set_swatch(&swatch(&color, dark));
        if let Some((_, btn)) = self.swatch_buttons.iter().find(|(n, _)| *n == color) {
            btn.set_active(true);
        }
        self.canvas.area.queue_draw();
    }

    fn set_ink(&self, color: &str) {
        let old = self.canvas.color.replace(color.into());
        self.ink_dot.remove_css_class(&ink_class(&old));
        self.ink_dot.add_css_class(&ink_class(color));
    }

    fn on_swatch(&self, name: &str) {
        if self.note.borrow().color == name {
            return;
        }
        self.note.borrow_mut().color = name.into();
        self.apply_color();
        self.schedule_save();
    }

    // -- tools ----------------------------------------------------------

    /// Select a tool: `"text"` types, every other tool draws on the note.
    pub fn set_tool(&self, tool: &str, initial: bool) {
        let Some((tool, btn)) = self.tool_buttons.iter().find(|(t, _)| *t == tool) else { return };
        let tool: &'static str = tool;
        *self.tool.borrow_mut() = tool;
        if !btn.is_active() {
            btn.set_active(true); // the handler sees the tool is already set
        }
        let drawing = tool != "text";
        if drawing {
            *self.last_draw_tool.borrow_mut() = tool;
        }
        let canvas_tool = if tool == "shape" { *self.shape.borrow() } else { tool };
        self.canvas.set_tool(canvas_tool);
        // The note's mode is still saved, so older versions open it the same way.
        self.note.borrow_mut().mode = if drawing { "draw" } else { "text" }.into();
        self.canvas.area.set_can_target(drawing);
        self.ink_btn.set_sensitive(drawing && tool != "eraser");
        if drawing {
            self.close_search(false);
            self.editor.show_read();
        } else if !initial {
            self.editor.show_edit(None);
        }
        self.update_placeholder();
        self.update_undo_buttons();
        if !initial {
            self.schedule_save();
        }
    }

    pub fn tool(&self) -> &'static str {
        *self.tool.borrow()
    }

    /// Pick the shape the shape tool draws, and switch to it.
    pub fn choose_shape(&self, shape: &str) {
        let Some(shape) = SHAPES.iter().find(|s| **s == shape) else { return };
        *self.shape.borrow_mut() = shape;
        self.shape_btn.set_icon_name(shape_icon(shape));
        self.shape_btn.set_tooltip_text(Some(&format!("{} (S)", shape_name(shape))));
        if let Some((_, btn)) = self.shape_buttons.iter().find(|(s, _)| s == shape)
            && !btn.is_active()
        {
            btn.set_active(true);
        }
        if self.tool() == "shape" {
            self.canvas.set_tool(shape);
        } else {
            self.set_tool("shape", false);
        }
    }

    /// Ctrl+D: between typing and the last drawing tool.
    fn toggle_draw(&self) {
        let tool = if self.tool() == "text" { *self.last_draw_tool.borrow() } else { "text" };
        self.set_tool(tool, false);
    }

    pub fn mode(&self) -> String {
        self.note.borrow().mode.clone()
    }

    /// Whether undo (or redo) is for the text: with the text tool, unless a
    /// picture is selected or was the last thing changed.
    fn undoing_text(&self, redo: bool) -> bool {
        if self.tool() != "text" {
            return false;
        }
        let d = self.canvas.drawing.borrow();
        let can = if redo { d.can_redo() } else { d.can_undo() };
        !(can && (self.canvas.selected().is_some() || self.pictures_edited.get()))
    }

    /// Undo in whatever the current tool works on: the text or the drawing.
    fn undo(&self) {
        if self.undoing_text(false) {
            self.editor.buffer.undo();
        } else {
            self.canvas.undo();
        }
    }

    fn redo(&self) {
        if self.undoing_text(true) {
            self.editor.buffer.redo();
        } else {
            self.canvas.redo();
        }
    }

    fn redo_or_undo(&self, redo: bool) {
        if redo { self.redo() } else { self.undo() }
    }

    fn toggle_read(&self) {
        if self.mode() == "draw" {
            return;
        }
        if self.editor.reading() {
            self.editor.show_edit(None);
        } else {
            self.close_search(false);
            self.editor.show_read();
        }
    }

    fn update_placeholder(&self) {
        let n = self.note.borrow();
        self.placeholder
            .set_visible(n.text.is_empty() && n.mode == "text" && n.strokes.is_empty() && n.pictures.is_empty());
    }

    // -- events ---------------------------------------------------------

    fn on_text_changed(&self) {
        self.pictures_edited.set(false);
        self.canvas.select(None); // typing goes to the text
        let text = self.editor.text();
        self.note.borrow_mut().text = text;
        self.update_placeholder();
        self.update_title();
        if self.search_open() {
            let cb = self.bind(|w| w.with_search(|d| d.refresh(false)));
            glib::idle_add_local_once(cb);
        }
        self.schedule_save();
    }

    fn on_drawing_changed(&self) {
        let (strokes, pictures) = {
            let d = self.canvas.drawing.borrow();
            (d.strokes.clone(), d.pictures.clone())
        };
        {
            let mut n = self.note.borrow_mut();
            if self.tool() == "text" && n.pictures != pictures {
                self.pictures_edited.set(true); // undo is for them now
            }
            n.strokes = strokes;
            n.pictures = pictures;
        }
        self.update_undo_buttons();
        self.update_placeholder();
        self.schedule_save();
    }

    fn update_undo_buttons(&self) {
        let d = self.canvas.drawing.borrow();
        let undo = if self.undoing_text(false) { self.editor.buffer.can_undo() } else { d.can_undo() };
        let redo = if self.undoing_text(true) { self.editor.buffer.can_redo() } else { d.can_redo() };
        self.undo_btn.set_sensitive(undo);
        self.redo_btn.set_sensitive(redo);
    }

    fn update_title(&self) {
        // Keep the initial title until the compositor has seen it.
        let hypr = self.app().is_some_and(|a| a.hypr().is_some());
        if !hypr || self.window.is_mapped() {
            self.window.set_title(Some(&self.note.borrow().title()));
        }
    }

    fn open_search(&self) {
        if let Some(app) = self.app() {
            app.search_dialog().open(self);
        }
    }

    fn open_cleanup(&self) {
        if let Some(app) = self.app() {
            app.cleanup_dialog().open(self);
        }
    }

    pub(crate) fn close_cleanup(&self) {
        self.with_cleanup(|dialog| dialog.close(false));
    }

    fn with_cleanup(&self, f: impl FnOnce(&CleanupDialog)) {
        if let Some(dialog) = self.app().and_then(|app| app.existing_cleanup_dialog())
            && dialog.targets(self)
        {
            f(&dialog);
        }
    }

    fn cleanup_open(&self) -> bool {
        self.app().and_then(|app| app.existing_cleanup_dialog()).is_some_and(|dialog| dialog.targets(self))
    }

    fn with_search(&self, f: impl FnOnce(&SearchDialog)) {
        if let Some(dialog) = self.app().and_then(|app| app.existing_search_dialog())
            && dialog.targets(self)
        {
            f(&dialog);
        }
    }

    fn search_open(&self) -> bool {
        self.app().and_then(|app| app.existing_search_dialog()).is_some_and(|d| d.targets(self))
    }

    pub(crate) fn close_search(&self, focus: bool) {
        self.with_search(|d| d.close(focus));
    }

    fn cleanup(&self, operation: crate::cleanup::Cleanup) -> bool {
        let changed = self.editor.cleanup(operation);
        if self.tool() != "text" {
            self.set_tool("text", false);
        }
        self.editor.show_edit(None);
        changed
    }

    fn copy_all(&self) {
        let text = self.editor.text();
        let rendered = crate::markdown::render(&text, &crate::markdown::parse(&text));
        let clipboard = self.window.clipboard();
        if self.app().is_some_and(|app| app.rich_copy()) {
            let mut html = crate::markdown::clipboard_html(&rendered);
            let mut missing_picture = false;
            for picture in &self.note.borrow().pictures {
                match std::fs::read(self.canvas.picture_path(picture)) {
                    Ok(bytes) => {
                        let encoded = glib::base64_encode(&bytes);
                        html.push_str(&format!("<img src=\"data:image/png;base64,{encoded}\" alt=\"Note image\">"));
                    }
                    Err(_) => missing_picture = true,
                }
            }
            let plain = gdk::ContentProvider::for_value(&rendered.text.to_value());
            let rich = gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from_owned(html.into_bytes()));
            let provider = gdk::ContentProvider::new_union(&[rich, plain]);
            let message = if clipboard.set_content(Some(&provider)).is_err() {
                "Could not copy note"
            } else if missing_picture {
                "Copied text; some images were unavailable"
            } else {
                "Copied all content"
            };
            self.toast.add_toast(adw::Toast::new(message));
        } else {
            let provider = gdk::ContentProvider::for_value(&rendered.text.to_value());
            let message =
                if clipboard.set_content(Some(&provider)).is_ok() { "Copied all text" } else { "Could not copy note" };
            self.toast.add_toast(adw::Toast::new(message));
        }
    }

    fn reset_text_size(&self) {
        if let Some(index) = self.text_scale_index() {
            self.window.remove_css_class(&theme::note_text_scale_class(index));
        }
        self.note.borrow_mut().text_scale = None;
        self.schedule_save();
    }

    fn reset_size(&self) {
        let Some(app) = self.app() else { return };
        let (width, height) = app.new_note_size();
        let generation = self.resize_generation.get().wrapping_add(1);
        self.resize_generation.set(generation);
        self.window.unfullscreen();
        self.window.unmaximize();
        self.window.set_default_size(width, height);
        if let Some(hypr) = app.hypr() {
            if let Some(client) = hypr.find(&self.initial_title(), None) {
                hypr.place(client["address"].as_str().unwrap_or_default(), None, width, height);
            }
        } else if crate::x11::supports(&gtk::prelude::WidgetExt::display(&self.window)) {
            let cb = self.bind(move |w| {
                if generation != w.resize_generation.get() {
                    return;
                }
                if let Some(surface) = w.window.surface() {
                    crate::x11::resize_to_fit(&surface, width, height, (w.window.width(), w.window.height()));
                }
                w.schedule_save();
            });
            glib::timeout_add_local_once(Duration::from_millis(250), cb);
        } else {
            // An already mapped Wayland toplevel may retain the compositor's
            // last configured size despite set_default_size(). Temporarily
            // publish fixed size hints, then restore normal resizing.
            self.window.set_resizable(false);
            self.window.set_size_request(width, height);
            self.window.set_default_size(width, height);
            let weak = self.weak();
            let started = Instant::now();
            glib::timeout_add_local(Duration::from_millis(25), move || {
                let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
                let w = NoteWindow(inner);
                if generation != w.resize_generation.get() {
                    return glib::ControlFlow::Break;
                }
                let reached = w.window.content().is_some_and(|c| (c.width(), c.height()) == (width, height));
                if w.window.is_mapped() && !reached && started.elapsed() < Duration::from_millis(1200) {
                    return glib::ControlFlow::Continue;
                }
                w.window.set_size_request(MIN_NOTE_SIZE.0, MIN_NOTE_SIZE.1);
                w.window.set_resizable(true);
                w.schedule_save();
                if !reached && w.window.is_mapped() {
                    w.toast.add_toast(adw::Toast::new("Window manager limited the requested note size"));
                }
                glib::ControlFlow::Break
            });
        }
        self.schedule_save();
    }

    fn on_active_changed(&self) {
        let active = self.window.is_active();
        self.tool_bar.set_visible(active);
        if active {
            return;
        }
        let (mode, has_text) = {
            let n = self.note.borrow();
            (n.mode.clone(), !n.text.trim().is_empty())
        };
        if mode == "text" && has_text && !self.search_open() && !self.cleanup_open() {
            self.editor.show_read();
        }
        self.save_now();
    }

    fn on_key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        if self.window.visible_dialog().is_some() || self.editor.composing() {
            return false;
        }
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        match key {
            Key::f | Key::F if ctrl => {
                self.open_search();
                return true;
            }
            Key::h | Key::H if ctrl => {
                self.open_search();
                return true;
            }
            Key::Escape if self.search_open() => {
                self.close_search(true);
                return true;
            }
            _ => {}
        }
        match key {
            Key::v | Key::V if ctrl && !shift => return self.paste_picture(),
            Key::Insert if shift && !ctrl => return self.paste_picture(),
            _ if self.canvas.selected().is_some() && self.picture_key(key, ctrl) => {}
            Key::z | Key::Z | Key::y | Key::Y
                if ctrl && self.tool() == "text" && !self.undoing_text(shift || matches!(key, Key::y | Key::Y)) =>
            {
                self.redo_or_undo(shift || matches!(key, Key::y | Key::Y));
            }
            Key::e | Key::E if ctrl => self.toggle_read(),
            Key::d | Key::D if ctrl => self.toggle_draw(),
            Key::w | Key::W if ctrl => self.hide_note(),
            // Single-letter tool keys only while drawing: in the text tool they type.
            _ if self.tool() != "text" => match key {
                Key::z | Key::Z if ctrl && shift => self.canvas.redo(),
                Key::z | Key::Z if ctrl => self.canvas.undo(),
                Key::y | Key::Y if ctrl => self.canvas.redo(),
                Key::Escape => self.set_tool("text", false),
                Key::t | Key::p | Key::h | Key::s | Key::e if !ctrl => {
                    let tool = match key {
                        Key::t => "text",
                        Key::p => "pen",
                        Key::h => "highlighter",
                        Key::s => "shape",
                        _ => "eraser",
                    };
                    self.select_tool(tool);
                }
                _ => return false,
            },
            Key::Escape if !self.editor.reading() && !self.note.borrow().text.trim().is_empty() => {
                self.editor.show_read();
            }
            _ => return false,
        }
        true
    }

    /// Select a tool as if its button was clicked; a shape name picks that shape.
    pub fn select_tool(&self, tool: &str) {
        if SHAPES.contains(&tool) {
            self.choose_shape(tool);
        } else if let Some((_, btn)) = self.tool_buttons.iter().find(|(t, _)| *t == tool) {
            btn.set_active(true);
        }
    }

    pub fn select_color(&self, color: &str) {
        if let Some((_, btn)) = self.swatch_buttons.iter().find(|(c, _)| *c == color) {
            btn.set_active(true);
        }
    }

    fn text_scale_index(&self) -> Option<usize> {
        let scale = self.note.borrow().text_scale?;
        theme::TEXT_SCALES.iter().position(|&step| step == scale)
    }

    fn step_text_size(&self, larger: bool) {
        let current = self.text_scale_index();
        let scale = current.map_or_else(|| self.app().map_or(1.0, |app| app.text_scale()), |i| theme::TEXT_SCALES[i]);
        let next = theme::step_text_scale(scale, larger);
        if next == scale {
            return;
        }
        if let Some(index) = current {
            self.window.remove_css_class(&theme::note_text_scale_class(index));
        }
        let index = theme::TEXT_SCALES.iter().position(|&step| step == next).expect("a text size step");
        self.window.add_css_class(&theme::note_text_scale_class(index));
        self.note.borrow_mut().text_scale = Some(next);
        self.schedule_save();
    }

    fn on_pin_toggled(&self) {
        self.note.borrow_mut().pinned = self.pin_btn.is_active();
        if let Some(app) = self.app() {
            app.apply_pin(self);
        }
        self.with_search(|d| sync_tool_pin(&d.window, self));
        self.with_cleanup(|d| sync_tool_pin(&d.window, self));
        self.schedule_save();
    }

    // -- persistence & lifecycle ----------------------------------------

    pub fn schedule_save(&self) {
        if let Some(id) = self.save_id.borrow_mut().take() {
            id.remove();
        }
        let cb = self.bind(|w| {
            w.save_id.borrow_mut().take();
            w.save_now();
        });
        let id = glib::timeout_add_local_once(SAVE_DELAY, cb);
        *self.save_id.borrow_mut() = Some(id);
    }

    pub fn save_now(&self) {
        if let Some(id) = self.save_id.borrow_mut().take() {
            id.remove();
        }
        let Some(app) = self.app() else { return };
        if app.hypr().is_none()
            && self.window.width() > 0
            && !self.window.is_maximized()
            && !self.window.is_fullscreen()
        {
            let mut n = self.note.borrow_mut();
            (n.width, n.height) = (self.window.width(), self.window.height());
        }
        app.save_note(&self.note);
    }

    pub(crate) fn request_normal_startup_size(&self, width: i32, height: i32) {
        self.window.unmaximize();
        self.window.unfullscreen();

        if !std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|desktops| desktops.split(':').any(|desktop| desktop.eq_ignore_ascii_case("KDE")))
        {
            return;
        }

        // KWin's Maximizing placement uses the initial size hints. Keep them
        // fixed while it places the window, including after the first commit
        // on Wayland. Restore ordinary resizing once placement settles.
        self.window.set_resizable(false);
        let window = self.window.downgrade();
        let started = Instant::now();
        let mut requested_restore = false;
        glib::timeout_add_local(Duration::from_millis(25), move || {
            let Some(window) = window.upgrade() else { return glib::ControlFlow::Break };
            if !window.is_mapped() {
                window.set_resizable(true);
                return glib::ControlFlow::Break;
            }
            let maximized = window.is_maximized();
            let fullscreen = window.is_fullscreen();
            if (maximized || fullscreen) && !requested_restore {
                requested_restore = true;
                if fullscreen {
                    window.unfullscreen();
                }
                if maximized {
                    window.unmaximize();
                }
            }
            if started.elapsed() < PLASMA_PLACEMENT_TIME {
                return glib::ControlFlow::Continue;
            }
            if maximized || fullscreen {
                eprintln!("realer-xpad: window manager kept the new note maximized or fullscreen");
            } else {
                window.set_default_size(width, height);
            }
            window.set_resizable(true);
            glib::ControlFlow::Break
        });
    }

    pub fn show_note(&self) {
        self.note.borrow_mut().visible = true;
        self.window.present();
        if let Some(app) = self.app() {
            app.save_note(&self.note);
        }
    }

    pub fn hide_note(&self) {
        self.close_search(false);
        self.close_cleanup();
        if let Some(app) = self.app() {
            app.sync_geometry(self);
        }
        self.note.borrow_mut().visible = false;
        self.save_now();
        self.window.set_visible(false);
    }

    pub fn confirm_delete(&self) {
        if let Some(app) = self.app() {
            app.confirm_delete(&self.id(), self.window.upcast_ref());
        }
    }
}

/// Coordinates X11 placement and cancels any pending move when a modeless
/// window closes or switches to a different note.
#[derive(Default)]
struct ToolWindowPlacement(Rc<std::cell::Cell<u32>>);

impl ToolWindowPlacement {
    fn cancel(&self) {
        self.0.set(self.0.get().wrapping_add(1));
    }

    fn attach(&self, window: &gtk::Window, note: &NoteWindow) {
        self.cancel();
        if !crate::x11::supports(&gtk::prelude::WidgetExt::display(window)) {
            window.set_transient_for(Some(&note.window));
            return;
        }
        // KWin can center a transient on its parent. Place the floating window
        // before assigning the parent, then verify again after restoring the link.
        window.set_transient_for(None::<&gtk::Window>);
        let ticket = self.0.get();
        let generation = Rc::downgrade(&self.0);
        let window = window.downgrade();
        let note = note.weak();
        let mut placement = crate::x11::Placement::default();
        let mut attempts = 0;
        let mut transient_set = false;
        glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some((window, note)) = window.upgrade().zip(note.upgrade().map(NoteWindow)) else {
                return glib::ControlFlow::Break;
            };
            if !generation.upgrade().is_some_and(|current| current.get() == ticket) {
                return glib::ControlFlow::Break;
            }
            attempts += 1;
            let placed = window.surface().zip(note.window.surface()).is_some_and(|(surface, source)| {
                placement.advance_smart(
                    &surface,
                    crate::store::NotePosition::Center,
                    std::slice::from_ref(&source),
                    Some(&source),
                    false,
                )
            });
            if placed || attempts >= 20 {
                if transient_set {
                    return glib::ControlFlow::Break;
                }
                window.set_transient_for(Some(&note.window));
                sync_tool_pin(&window, &note);
                transient_set = true;
                placement = crate::x11::Placement::default();
                attempts = 0;
            }
            glib::ControlFlow::Continue
        });
    }
}

fn sync_tool_pin(window: &gtk::Window, note: &NoteWindow) {
    if let Some(surface) = window.surface() {
        crate::x11::set_above(&surface, note.note.borrow().pinned);
    }
}

/// One reusable, modeless cleanup window per application.
pub(crate) struct CleanupDialog {
    window: gtk::Window,
    target: RefCell<Weak<Inner>>,
    syntax: gtk::DropDown,
    status: gtk::Label,
    placement: ToolWindowPlacement,
}

impl CleanupDialog {
    pub(crate) fn new(app: &App) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(app.adw())
            .title("Text Cleanup")
            .modal(false)
            .default_width(480)
            .default_height(350)
            .resizable(false)
            .build();

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(16)
            .margin_end(16)
            .build();
        let intro =
            gtk::Label::new(Some("Choose one or more operations. Each action is applied immediately to this note."));
        intro.set_xalign(0.0);
        intro.set_wrap(true);
        content.append(&intro);

        let blank_button = gtk::Button::with_label("Remove Blank Lines");
        content.append(&Self::action_row(
            "Remove Blank Lines",
            "Remove empty lines and lines containing only spaces or tabs.",
            &blank_button,
        ));
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let syntax = gtk::DropDown::from_strings(&[
            "Shell / Python / YAML (#)",
            "C / JavaScript (//, /* */)",
            "HTML / XML (<!-- -->)",
        ]);
        syntax.set_hexpand(true);
        let comments_button = gtk::Button::with_label("Remove Comments");
        let comments = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let comments_title = gtk::Label::new(Some("Remove Comments"));
        comments_title.add_css_class("heading");
        comments_title.set_xalign(0.0);
        let comments_description = gtk::Label::new(Some(
            "Remove comments using the selected syntax. Unsupported or ambiguous constructs are left unchanged.",
        ));
        comments_description.set_xalign(0.0);
        comments_description.set_wrap(true);
        comments.append(&comments_title);
        comments.append(&comments_description);
        let syntax_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        syntax_row.append(&syntax);
        syntax_row.append(&comments_button);
        comments.append(&syntax_row);
        content.append(&comments);
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let trim_button = gtk::Button::with_label("Trim Each Line");
        content.append(&Self::action_row(
            "Trim Each Line",
            "Remove leading and trailing whitespace on every line. This also removes code indentation.",
            &trim_button,
        ));

        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.set_visible(false);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        status.set_hexpand(true);
        footer.append(&status);
        let done = gtk::Button::with_label("Done");
        done.set_halign(gtk::Align::End);
        footer.append(&done);
        content.append(&footer);
        window.set_child(Some(&content));

        let dialog = Rc::new(Self {
            window,
            target: RefCell::default(),
            syntax,
            status,
            placement: ToolWindowPlacement::default(),
        });

        let weak = Rc::downgrade(&dialog);
        blank_button.connect_clicked(move |button| {
            if let Some(dialog) = weak.upgrade() {
                dialog.apply(crate::cleanup::Cleanup::BlankLines, "Removed blank lines.", "No blank lines to remove.");
                button.grab_focus();
            }
        });

        let weak = Rc::downgrade(&dialog);
        comments_button.connect_clicked(move |button| {
            if let Some(dialog) = weak.upgrade() {
                let (operation, changed, unchanged) = match dialog.syntax.selected() {
                    1 => (
                        crate::cleanup::Cleanup::Slash,
                        "Removed C / JavaScript comments.",
                        "No supported C / JavaScript comments found.",
                    ),
                    2 => (
                        crate::cleanup::Cleanup::Html,
                        "Removed HTML / XML comments.",
                        "No supported HTML / XML comments found.",
                    ),
                    _ => (
                        crate::cleanup::Cleanup::Hash,
                        "Removed Shell / Python / YAML comments.",
                        "No supported Shell / Python / YAML comments found.",
                    ),
                };
                dialog.apply(operation, changed, unchanged);
                button.grab_focus();
            }
        });

        let weak = Rc::downgrade(&dialog);
        trim_button.connect_clicked(move |button| {
            if let Some(dialog) = weak.upgrade() {
                dialog.apply(
                    crate::cleanup::Cleanup::Trim,
                    "Trimmed leading and trailing whitespace.",
                    "No line-edge whitespace to trim.",
                );
                button.grab_focus();
            }
        });

        let weak = Rc::downgrade(&dialog);
        done.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close(true);
            }
        });

        let weak = Rc::downgrade(&dialog);
        dialog.window.connect_close_request(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close(true);
            }
            glib::Propagation::Stop
        });

        dialog
    }

    fn action_row(title: &str, description: &str, button: &gtk::Button) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 4);
        labels.set_hexpand(true);
        let title = gtk::Label::new(Some(title));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        let description = gtk::Label::new(Some(description));
        description.set_xalign(0.0);
        description.set_wrap(true);
        labels.append(&title);
        labels.append(&description);
        row.append(&labels);
        button.set_valign(gtk::Align::Center);
        row.append(button);
        row
    }

    fn apply(&self, operation: crate::cleanup::Cleanup, changed: &str, unchanged: &str) {
        if let Some(note) = self.target.borrow().upgrade().map(NoteWindow) {
            let modified = note.cleanup(operation);
            self.status.set_label(if modified { changed } else { unchanged });
        } else {
            self.status.set_label("This note is no longer available.");
        }
        self.status.set_visible(true);
    }

    fn targets(&self, note: &NoteWindow) -> bool {
        self.target.borrow().ptr_eq(&note.weak())
    }

    fn open(&self, note: &NoteWindow) {
        if !self.targets(note) {
            *self.target.borrow_mut() = note.weak();
            self.placement.attach(&self.window, note);
            self.status.set_visible(false);
        }
        self.window.unmaximize();
        self.window.unfullscreen();
        self.window.present();
        sync_tool_pin(&self.window, note);
    }

    fn close(&self, focus: bool) {
        self.placement.cancel();
        self.window.set_visible(false);
        if focus
            && let Some(note) = self.target.borrow().upgrade().map(NoteWindow)
            && note.window.is_visible()
        {
            note.window.present();
        }
        self.target.replace(Weak::new());
        self.window.set_transient_for(None::<&gtk::Window>);
    }
}

/// One reusable, non-modal search window per application. The target is weak:
/// neither the dialog nor its signal handlers keep a deleted note alive.
pub(crate) struct SearchDialog {
    window: gtk::Window,
    target: RefCell<Weak<Inner>>,
    query: gtk::Entry,
    replacement: gtk::Entry,
    case_sensitive: gtk::CheckButton,
    count: gtk::Label,
    status: gtk::Label,
    controls: [gtk::Button; 4],
    index: std::cell::Cell<usize>,
    placement: ToolWindowPlacement,
}

impl SearchDialog {
    pub(crate) fn new(app: &App) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(app.adw())
            .title("Find and Replace")
            .modal(false)
            .default_width(420)
            .default_height(220)
            .resizable(false)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(12);
        content.set_margin_bottom(12);
        content.set_margin_start(12);
        content.set_margin_end(12);
        let query = gtk::Entry::builder().placeholder_text("Find").hexpand(true).build();
        let replacement = gtk::Entry::builder().placeholder_text("Replace with").hexpand(true).build();
        let count = gtk::Label::new(Some("0/0"));
        count.update_property(&[gtk::accessible::Property::Label("Current match / total matches")]);
        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_wrap(true);
        let case_sensitive = gtk::CheckButton::with_label("Match case");
        let previous = gtk::Button::from_icon_name("go-up-symbolic");
        previous.set_tooltip_text(Some("Previous match (Shift+Enter)"));
        let next = gtk::Button::from_icon_name("go-down-symbolic");
        next.set_tooltip_text(Some("Next match (Enter)"));
        let replace = gtk::Button::with_label("Replace");
        let replace_all = gtk::Button::with_label("Replace All");
        let close = gtk::Button::with_label("Close");
        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        navigation.append(&previous);
        navigation.append(&next);
        navigation.append(&count);
        navigation.append(&case_sensitive);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.append(&replace);
        actions.append(&replace_all);
        actions.append(&close);
        content.append(&query);
        content.append(&navigation);
        content.append(&replacement);
        content.append(&actions);
        content.append(&status);
        window.set_child(Some(&content));
        let dialog = Rc::new(Self {
            window,
            target: RefCell::default(),
            query,
            replacement,
            case_sensitive,
            count,
            status,
            controls: [previous, next, replace, replace_all],
            index: Default::default(),
            placement: ToolWindowPlacement::default(),
        });
        let weak = Rc::downgrade(&dialog);
        dialog.query.connect_changed(move |_| {
            if let Some(d) = weak.upgrade() {
                d.index.set(0);
                d.status.set_label("");
                d.refresh(true);
            }
        });
        let weak = Rc::downgrade(&dialog);
        dialog.case_sensitive.connect_toggled(move |_| {
            if let Some(d) = weak.upgrade() {
                d.index.set(0);
                d.status.set_label("");
                d.refresh(true);
            }
        });
        for (button, action) in dialog.controls.iter().zip([
            (|d: &Self| d.navigate(false)) as fn(&Self),
            |d| d.navigate(true),
            |d| d.replace(false),
            |d| d.replace(true),
        ]) {
            let weak = Rc::downgrade(&dialog);
            button.connect_clicked(move |_| {
                if let Some(d) = weak.upgrade() {
                    action(&d);
                }
            });
        }
        let weak = Rc::downgrade(&dialog);
        close.connect_clicked(move |_| {
            if let Some(d) = weak.upgrade() {
                d.close(true);
            }
        });
        let weak = Rc::downgrade(&dialog);
        dialog.window.connect_close_request(move |_| {
            if let Some(d) = weak.upgrade() {
                d.close(true);
            }
            glib::Propagation::Stop
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&dialog);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(d) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => d.close(true),
                gdk::Key::Return | gdk::Key::KP_Enter
                    if gtk::prelude::GtkWindowExt::focus(&d.window).is_some_and(|focus| {
                        focus == *d.query.upcast_ref::<gtk::Widget>() || focus.is_ancestor(&d.query)
                    }) =>
                {
                    d.navigate(!state.contains(gdk::ModifierType::SHIFT_MASK))
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        dialog.window.add_controller(keys);
        dialog
    }

    fn target(&self) -> Option<NoteWindow> {
        self.target.borrow().upgrade().map(NoteWindow)
    }

    fn targets(&self, note: &NoteWindow) -> bool {
        self.target().is_some_and(|w| Rc::ptr_eq(&w.0, &note.0))
    }

    fn open(self: &Rc<Self>, note: &NoteWindow) {
        if self.targets(note) {
            self.window.unmaximize();
            self.window.unfullscreen();
            self.window.set_default_size(420, 220);
            self.window.present();
            self.query.grab_focus();
            return;
        }
        let buffer = if note.editor.reading() { note.editor.read_view.buffer() } else { note.editor.buffer.clone() };
        let selected = buffer.selection_bounds().map(|(a, b)| buffer.text(&a, &b, false));
        self.close(false);
        *self.target.borrow_mut() = note.weak();
        self.placement.attach(&self.window, note);
        self.window.unmaximize();
        self.window.unfullscreen();
        self.window.set_default_size(420, 220);
        self.index.set(0);
        self.status.set_label("");
        note.set_tool("text", false);
        if let Some(text) = selected {
            self.query.set_text(&text);
        }
        self.window.present();
        self.query.grab_focus();
        self.refresh(true);
        sync_tool_pin(&self.window, note);
    }

    fn matches(&self, note: &NoteWindow) -> Vec<(i32, i32)> {
        note.editor.search_matches(&self.query.text(), self.case_sensitive.is_active())
    }

    fn refresh(&self, scroll: bool) {
        let Some(note) = self.target() else { return };
        let matches = self.matches(&note);
        let index = self.index.get().min(matches.len().saturating_sub(1));
        self.index.set(index);
        self.count.set_label(&format!("{}/{}", if matches.is_empty() { 0 } else { index + 1 }, matches.len()));
        for button in &self.controls {
            button.set_sensitive(!matches.is_empty());
        }
        self.count.set_tooltip_text(Some(if matches.is_empty() {
            "No matches"
        } else {
            "Current match / total matches"
        }));
        if matches.is_empty() && self.status.label().is_empty() && !self.query.text().is_empty() {
            self.status.set_label("No matches");
        } else if !matches.is_empty() && self.status.label() == "No matches" {
            self.status.set_label("");
        }
        note.editor.highlight_search(&matches, index, scroll);
    }

    fn navigate(&self, next: bool) {
        let Some(note) = self.target() else { return };
        let n = self.matches(&note).len();
        if n != 0 {
            let index = self.index.get().min(n - 1);
            self.index.set(if next { (index + 1) % n } else { (index + n - 1) % n });
        }
        self.refresh(true);
    }

    fn replace(&self, all: bool) {
        let Some(note) = self.target() else { return };
        let matches = self.matches(&note);
        if matches.is_empty() {
            return;
        }
        let replacement = self.replacement.text();
        let replaced = if all {
            note.editor.replace_matches(&matches, &replacement);
            self.index.set(0);
            matches.len()
        } else if let Some(&range) = matches.get(self.index.get()) {
            note.editor.replace_matches(&[range], &replacement);
            let after = range.0 + replacement.chars().count() as i32;
            let next = self.matches(&note).iter().position(|&(start, _)| start >= after).unwrap_or(0);
            self.index.set(next);
            1
        } else {
            0
        };
        note.editor.refresh();
        self.refresh(true);
        self.status.set_label(&format!("Replaced {replaced} matches"));
    }

    fn close(&self, focus: bool) {
        self.placement.cancel();
        let note = self.target();
        *self.target.borrow_mut() = Weak::new();
        self.window.set_visible(false);
        self.window.set_transient_for(None::<&gtk::Window>);
        if let Some(note) = note {
            note.editor.highlight_search(&[], 0, false);
            if focus && note.window.is_visible() {
                note.window.present();
                note.editor.show_edit(None);
            } else if !note.window.is_active() && !note.editor.text().trim().is_empty() {
                note.editor.show_read();
            }
        }
    }
}

pub fn initial_title(id: &str) -> String {
    format!("realer-xpad-{id}")
}

fn menu(can_pin: bool, pin_btn: &gtk::ToggleButton) -> gio::Menu {
    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    section.append(Some("New Note"), Some("win.new-note-beside"));
    section.append(Some("All Notes"), Some("app.manager"));
    section.append(Some("Preferences…"), Some("app.preferences"));
    section.append(Some("Hide All Notes"), Some("app.hide-all"));
    menu.append_section(None, &section);
    let section = gio::Menu::new();
    if can_pin {
        let pin_label = |pinned| if pinned { "Unpin from Top" } else { "Pin to Top" };
        section.append(Some(pin_label(pin_btn.is_active())), Some("win.pin-to-top"));
        let section = section.clone();
        pin_btn.connect_toggled(move |button| {
            section.remove(0);
            section.insert(0, Some(pin_label(button.is_active())), Some("win.pin-to-top"));
        });
    } else {
        section.append(Some("Pin to Top unavailable in this session"), Some("win.pin-to-top"));
    }
    section.append(Some("Decrease text size"), Some("win.text-smaller"));
    section.append(Some("Increase text size"), Some("win.text-larger"));
    section.append(Some("Reset text size"), Some("win.text-reset"));
    section.append(Some("Text Cleanup…"), Some("win.cleanup-open"));
    section.append(Some("Delete Note"), Some("win.delete"));
    menu.append_section(None, &section);
    menu
}
