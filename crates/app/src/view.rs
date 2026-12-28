//! The window: a toolbar (search, drive, eject, refresh, theme, log), an error banner, the two
//! episode lists, and an action bar that shows the drive's space, the Sync and Delete buttons,
//! and a running sync's progress. Menus open under their toolbar buttons; deleting and the log
//! open as dialogs; results come up as toasts over the action bar.

use castoff_core::format::{format_bytes, format_date, format_duration, format_speed};
use castoff_core::{Drive, Episode};
use rune::tok::{Family, TextStyle};
use rune::{
    Align, Beat, Color, Cx, Easing, El, IntoTextStr, LoopSpec, Mods, PointerPress, PopupItem,
    PopupMenu, ScrollSpec, Sequence, Side, Spring, Transition, Tx, col, el, icon, row, text,
    text_input,
};

use rune_kit::{ScrollBar, ScrollBarStyle};

use crate::icons;
use crate::keys::{self, SEARCH, list_key, row_key};
use crate::logic;
use crate::state::{AppView, BoatMove, DebugMessage, Level, Pane, State, ToastAction};
use crate::theme::{Colors, THEMES, is_light};

/// Below this window width the size column folds into each row's second line.
const NARROW: f32 = 1000.0;
/// An episode row's height, for paging.
const ROW_H: f32 = 54.0;

const fn ts(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

fn tnum(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).features("'tnum' 1")
}

fn label(s: impl IntoTextStr, style: TextStyle, color: Color) -> El {
    text(s).font(style).color(color)
}

fn mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::SystemMono)
}

use crate::logic::plural;

/// Three dots breathing in turn.
fn spinner(key: &str, color: Color) -> El {
    let mut r = row()
        .key(key.to_string())
        .gap(4.0)
        .center_y()
        .role("status")
        .label("Loading");
    for i in 0..3 {
        r = r.child(
            el().key(format!("dot{i}"))
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(color)
                .looping(LoopSpec::opacity(0.9, f64::from(i) * 0.15, 0.25, 1.0)),
        );
    }
    r
}

// ---------------------------------------------------------------------------------------------
// Controls

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    /// A plain button with red text: the risky answer in a dialog whose default is the safe one.
    Destructive,
    Secondary,
    Quiet,
}

/// A text button. A disabled one draws dimmed and does nothing.
fn button(
    c: &Colors,
    key: &str,
    text_: impl Into<String>,
    glyph: Option<&'static rune::Icon>,
    kind: Kind,
    enabled: bool,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let text_ = text_.into();
    let (fill, ink, border) = match kind {
        // Disabled, the accent fill would still read as clickable: drawn as a plain button.
        Kind::Primary if !enabled => (c.element, c.text_secondary, c.border.alpha(0.8)),
        Kind::Primary => (c.accent, c.background, Color::TRANSPARENT),
        Kind::Destructive => (c.element, c.error, c.border.alpha(0.8)),
        Kind::Secondary => (c.element, c.text, c.border.alpha(0.8)),
        Kind::Quiet => (Color::TRANSPARENT, c.text_secondary, Color::TRANSPARENT),
    };
    let mut b = row()
        .key(key.to_string())
        .gap(7.0)
        .center()
        .px(if kind == Kind::Quiet { 8.0 } else { 14.0 })
        .h(32.0)
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .role("button")
        .label(text_.clone())
        .no_window_drag()
        .disabled(!enabled)
        .focusable(enabled)
        .keyboard_focus_only()
        .opacity(if enabled { 1.0 } else { 0.45 });
    if let Some(g) = glyph {
        b = b.child(icon(g, 14.0).color(ink));
    }
    b = b.child(label(text_, ts(13.0, 600.0), ink));
    if enabled {
        b = b
            .hover(if kind == Kind::Quiet {
                c.hover
            } else {
                Color::WHITE.alpha(0.08)
            })
            .press(Color::BLACK.alpha(0.14))
            .on_press(on_press);
    }
    b
}

/// A square toolbar button with a tooltip.
fn icon_button(
    c: &Colors,
    key: &str,
    glyph: &'static rune::Icon,
    help: &str,
    keys_: &[&str],
    enabled: bool,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let mut b = el()
        .key(key.to_string())
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .role("button")
        .label(help.to_string())
        .help(help.to_string())
        .help_keys(keys_.iter().copied())
        .no_window_drag()
        .disabled(!enabled)
        .focusable(enabled)
        .keyboard_focus_only()
        .opacity(if enabled { 1.0 } else { 0.4 })
        .child(icon(glyph, 16.0).color(c.text_secondary));
    if enabled {
        b = b.hover(c.hover_strong).press(c.press).on_press(on_press);
    }
    b
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Off,
    On,
    Mixed,
}

fn checkbox(c: &Colors, key: &str, state: Check) -> El {
    let on = state != Check::Off;
    let b = el()
        .key(key.to_string())
        .size(18.0, 18.0)
        .radius(5.0)
        .center()
        .fill(if on { c.accent } else { Color::TRANSPARENT })
        .border(1.5, if on { c.accent } else { c.text_dim.alpha(0.7) })
        .role("checkbox");
    let b = match state {
        Check::Mixed => b.checked_mixed(),
        _ => b.checked(state == Check::On),
    };
    match state {
        Check::On => b.child(icon(&icons::CHECK, 13.0).color(c.background)),
        Check::Mixed => b.child(icon(&icons::MINUS, 13.0).color(c.background)),
        Check::Off => b.hover(c.accent.alpha(0.18)),
    }
}

/// A small on/off pill in a pane header.
#[allow(clippy::too_many_arguments)]
fn chip(
    c: &Colors,
    key: &str,
    text_: &str,
    glyph: Option<&'static rune::Icon>,
    on: Option<bool>,
    enabled: bool,
    help: &str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    // `None`: a plain button; `Some`: a toggle, and whether it's on.
    let toggle = on.is_some();
    let on = on.unwrap_or(false);
    let ink = if on { c.accent } else { c.text_secondary };
    let mut b = row()
        .key(key.to_string())
        .gap(5.0)
        .center()
        .px(if glyph.is_some() { 0.0 } else { 10.0 })
        .min_w(26.0)
        .h(26.0)
        .radius(13.0)
        .fill(if on {
            c.accent.alpha(0.16)
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, if on { c.accent.alpha(0.5) } else { c.border })
        .role("button")
        .label(text_.to_string())
        .help(if glyph.is_some() {
            format!("{text_}: {help}")
        } else {
            help.to_string()
        })
        .disabled(!enabled)
        .focusable(enabled)
        .keyboard_focus_only()
        .opacity(if enabled { 1.0 } else { 0.45 });
    if toggle {
        b = b.checked(on);
    }
    if let Some(g) = glyph {
        // Compact: the icon alone, with the name as tooltip and label.
        b = b.child(icon(g, 14.0).color(ink));
    } else {
        if on {
            b = b.child(icon(&icons::CHECK, 12.0).color(ink));
        }
        b = b.child(label(text_.to_string(), ts(12.0, 550.0), ink));
    }
    if enabled {
        b = b.hover(c.hover_strong).press(c.press).on_press(on_press);
    }
    b
}

fn scroll_bar_style(c: &Colors) -> ScrollBarStyle {
    ScrollBarStyle::neutral(true)
        .thumb(c.text_dim)
        .thumb_hover(c.text_secondary)
}

// ---------------------------------------------------------------------------------------------
// The window

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Return presses the focused button, as Space does; with no button focused it goes on to
    // `keys::on_key`.
    cx.press_on_return();
    let c = Colors::of(&s.theme, cx.system_dark());
    let size = cx
        .layout_size("root")
        .map_or((1100.0, 700.0), |[w, h]| (w, h));
    let inset = cx.titlebar_inset();

    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(c.background)
        .child(toolbar(s, &c, size, inset));
    if !s.error.is_empty() {
        root = root.child(error_banner(s, &c));
    }
    root = root
        .child(panes(s, &c, size.0))
        .child(action_bar(s, &c, size.0));
    match s.view {
        AppView::Normal => {}
        AppView::DriveSelection => {
            root = popover(root, &c, "drives", "drive-button", drive_menu(s, &c, size))
        }
        AppView::ThemeSelection => {
            root = popover(
                root,
                &c,
                "themes",
                "theme-button",
                theme_menu(s, &c, size, cx.system_dark()),
            )
        }
        AppView::Confirm => root = dialog(root, &c, "confirm", false, confirm(s, &c)),
        AppView::Debug => root = dialog(root, &c, "debug", true, debug_log(s, &c, size)),
        AppView::QuitConfirm => root = dialog(root, &c, "quit", false, quit_confirm(s, &c)),
    }
    // Over any dialog, so "Copied" shows while the log is open.
    if let Some(t) = &s.toast {
        root = root.child(toast(&c, t));
    }
    root
}

fn toolbar(s: &State, c: &Colors, size: (f32, f32), inset: f32) -> El {
    let lead = if inset > 0.0 { inset + 14.0 } else { 18.0 };
    let mut left = row()
        .key("toolbar-left")
        .pl(lead)
        .gap(10.0)
        .center_y()
        .child(
            row()
                .key("logo")
                .gap(8.0)
                .center_y()
                .child(
                    el().key("badge")
                        .size(24.0, 24.0)
                        .radius(7.0)
                        .center()
                        .gradient(c.status_app, c.accent)
                        .clip_rounded(7.0)
                        .no_window_drag()
                        .on_press(|s: &mut State| s.sail(BoatMove::Wiggle))
                        .child(boat(s, c)),
                )
                .child(label("Castoff", ts(16.0, 720.0).tracking(-0.2), c.text)),
        );
    if s.debug_enabled {
        left = left.child(
            col()
                .key("debug-info")
                .gap(1.0)
                .on_press(|s: &mut State| keys::open_debug(s))
                .child(label(
                    "DEBUG MODE",
                    ts(10.0, 700.0).tracking(0.6),
                    c.status_debug,
                ))
                .child(label(
                    format!(
                        "{}  ·  {}×{}",
                        s.last_key.as_deref().unwrap_or("—"),
                        size.0.round(),
                        size.1.round()
                    ),
                    mono(10.0, 500.0),
                    c.status_debug.alpha(0.85),
                )),
        );
    }

    let busy = s.busy();
    let refreshing = s.refreshing();
    let right = row()
        .key("toolbar-right")
        .pr(14.0)
        .gap(4.0)
        .center_y()
        .child(drive_button(s, c))
        .child(icon_button(
            c,
            "eject-button",
            &icons::EJECT,
            "Eject drive",
            &["⌘", "E"],
            s.current_drive.is_some() && !busy,
            |s, _| logic::eject(s),
        ))
        .child(el().w(1.0).h(18.0).mx(4.0).fill(c.border))
        .child(if refreshing {
            el().key("refresh-button")
                .size(32.0, 32.0)
                .center()
                .label("Refreshing")
                .child(spinner("spinner", c.text_secondary))
        } else {
            icon_button(
                c,
                "refresh-button",
                &icons::REFRESH,
                "Refresh",
                &["⌘", "R"],
                !busy,
                |s, tx| {
                    keys::command(s, "r", tx);
                },
            )
        })
        .child(icon_button(
            c,
            "theme-button",
            &icons::PALETTE,
            "Theme",
            &["⌘", ","],
            true,
            |s, _| keys::open_themes(s),
        ))
        .child(icon_button(
            c,
            "log-button",
            &icons::LOG,
            "Activity log",
            &["⌘", "L"],
            true,
            |s, _| keys::open_debug(s),
        ));

    row()
        .key("header")
        .w_full()
        .h(52.0)
        .center_y()
        .gap(16.0)
        .window_drag()
        .child(left)
        .child(
            row()
                .key("toolbar-middle")
                .grow(1.0)
                .min_w(0.0)
                .justify_center()
                .child(search_field(s, c, size.0)),
        )
        .child(right)
}

// The logo's sailboat. It sails in at launch, bobs while a sync runs, and sails off and back
// when a sync lands or a drive is cast off. Reduce Motion holds it still (Rune holds a loop's
// calm pose and skips one-shots).

const LAUNCH: &[Beat] = &[
    Beat::new(0.0).translate(-22.0, 0.0).rotate(-0.12),
    Beat::new(0.9)
        .translate(1.5, 0.0)
        .rotate(0.06)
        .easing(Easing::ENTER),
    Beat::new(1.3).easing(Easing::EASE_IN_OUT),
];

const BOB: &[Beat] = &[
    Beat::new(0.0).rotate(-0.09).translate(0.0, 0.6),
    Beat::new(0.8)
        .rotate(0.09)
        .translate(0.0, -0.6)
        .easing(Easing::EASE_IN_OUT),
    Beat::new(1.6)
        .rotate(-0.09)
        .translate(0.0, 0.6)
        .easing(Easing::EASE_IN_OUT),
];

const VOYAGE: &[Beat] = &[
    Beat::new(0.0),
    Beat::new(0.15).rotate(-0.1).easing(Easing::EASE_OUT),
    Beat::new(0.7)
        .translate(24.0, -1.0)
        .rotate(0.05)
        .easing(Easing::EASE_IN),
    Beat::new(0.701).translate(-24.0, 0.0).opacity(0.0),
    Beat::new(0.75).translate(-22.0, 0.0),
    Beat::new(1.4).translate(1.0, 0.0).easing(Easing::ENTER),
    Beat::new(1.7).easing(Easing::EASE_IN_OUT),
];

const WIGGLE: &[Beat] = &[
    Beat::new(0.0),
    Beat::new(0.12).rotate(-0.22).easing(Easing::EASE_OUT),
    Beat::new(0.32).rotate(0.16).easing(Easing::EASE_IN_OUT),
    Beat::new(0.5).rotate(-0.07).easing(Easing::EASE_IN_OUT),
    Beat::new(0.65).easing(Easing::EASE_IN_OUT),
];

fn boat(s: &State, c: &Colors) -> El {
    let glyph = icon(&icons::SAILBOAT, 15.0).color(c.background);
    if s.syncing() {
        return glyph
            .key("boat-sailing")
            .looping(LoopSpec::sequence(Sequence::new(BOB).repeating()));
    }
    let (m, n) = s.boat;
    let frames = match m {
        BoatMove::Rest => return glyph.key("boat-rest"),
        BoatMove::Launch => LAUNCH,
        BoatMove::Voyage => VOYAGE,
        BoatMove::Wiggle => WIGGLE,
    };
    glyph
        .key(format!("boat-{n}"))
        .looping(LoopSpec::sequence(Sequence::new(frames).release()))
}

fn search_field(s: &State, c: &Colors, width: f32) -> El {
    let mut field = row()
        .key("search")
        .w_full()
        .max_w(380.0)
        .min_w(120.0)
        .h(32.0)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .radius(8.0)
        .fill(c.element.alpha(0.7))
        .border(1.0, c.border.alpha(0.7))
        .focus_within_ring(2.0, 1.0, c.accent.alpha(0.6))
        .no_window_drag()
        .role("search")
        .child(icon(&icons::SEARCH, 14.0).color(c.text_dim))
        .child(
            text_input(&s.search, ts(13.0, 450.0))
                .key(SEARCH)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .color(c.text)
                .caret(c.accent, c.accent.alpha(0.3))
                .placeholder(
                    if width < NARROW {
                        "Search"
                    } else {
                        "Search episodes and shows"
                    },
                    c.text_dim,
                )
                .label("Search episodes")
                .on_edit(|s: &mut State| &mut s.search)
                .on_input_key(keys::search_key),
        );
    if !s.search.text.is_empty() {
        field = field.child(
            el().key("search-clear")
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .fill(c.text_dim.alpha(0.35))
                .hover(c.text_dim.alpha(0.55))
                .role("button")
                .label("Clear search")
                .on_press(|s: &mut State| keys::clear_search(s))
                .child(icon(&icons::CLOSE, 11.0).color(c.background)),
        );
    }
    field
}

fn drive_button(s: &State, c: &Colors) -> El {
    let (name, color) = match &s.current_drive {
        Some(d) => (d.name.clone(), c.text),
        None if s.scanning || s.loading_drive => ("Looking…".to_string(), c.text_dim),
        None if s.drives.is_empty() => ("No Drive".to_string(), c.text_dim),
        None => ("Choose Drive".to_string(), c.text_secondary),
    };
    let open = s.view == AppView::DriveSelection;
    let mut b = row()
        .key("drive-button")
        .gap(7.0)
        .center_y()
        .pl(10.0)
        .pr(7.0)
        .h(32.0)
        // A steady width keeps the search field from shifting as the name changes.
        .min_w(150.0)
        .max_w(240.0)
        .radius(8.0)
        .fill(if open { c.hover_strong } else { c.element })
        .border(1.0, c.border.alpha(0.8))
        .role("button")
        .label("Choose Drive")
        .a11y_value(name.clone())
        .help("Choose a drive")
        .help_keys(["⌘", "D"])
        .no_window_drag()
        .child(icon(&icons::DRIVE, 15.0).color(c.status_drive))
        .child(label(name, ts(13.0, 600.0), color).truncate().grow(1.0))
        .child(icon(&icons::CHEVRON_DOWN, 13.0).color(c.text_dim));
    if !s.busy() {
        b = b
            .focusable(true)
            .keyboard_focus_only()
            .hover(c.hover_strong)
            .press(c.press)
            .on_press(|s: &mut State| keys::open_drives(s));
    } else {
        b = b.disabled(true).opacity(0.6);
    }
    b
}

fn error_banner(s: &State, c: &Colors) -> El {
    row()
        .key("error")
        .mx(16.0)
        .mb(10.0)
        .pl(12.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .fill(c.error.alpha(0.12))
        .border(1.0, c.error.alpha(0.35))
        .role("alert")
        .transition(Transition::opacity())
        .child(icon(&icons::WARNING, 15.0).color(c.error))
        .child(
            label(s.error.clone(), ts(12.5, 500.0), c.error)
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .max_lines(3),
        )
        .child(button(
            c,
            "error-log",
            "Show log",
            None,
            Kind::Quiet,
            true,
            |s, _| keys::open_debug(s),
        ))
        .child(
            el().key("error-close")
                .size(24.0, 24.0)
                .radius(6.0)
                .center()
                .hover(c.error.alpha(0.15))
                .role("button")
                .label("Dismiss")
                .focusable(true)
                .keyboard_focus_only()
                .on_press(|s: &mut State| s.error.clear())
                .child(icon(&icons::CLOSE, 13.0).color(c.error)),
        )
}

// ---------------------------------------------------------------------------------------------
// The lists

fn panes(s: &State, c: &Colors, width: f32) -> El {
    let compact = width < NARROW;
    row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .gap(12.0)
        .child(pane(s, c, Pane::Mac, compact).grow(1.0).flex_basis(0.0))
        .child(pane(s, c, Pane::Drive, compact).grow(1.0).flex_basis(0.0))
}

fn pane(s: &State, c: &Colors, p: Pane, compact: bool) -> El {
    let focused = s.focused == p;
    let key = match p {
        Pane::Mac => "mac",
        Pane::Drive => "drive",
    };
    let (title, glyph) = match p {
        Pane::Mac => ("Apple Podcasts".to_string(), &icons::LAPTOP),
        Pane::Drive => (
            s.current_drive
                .as_ref()
                .map_or_else(|| "Drive".to_string(), |d| d.name.clone()),
            &icons::DRIVE,
        ),
    };
    let list = s.list(p);
    let visible = s.visible(p);
    let loading = match p {
        Pane::Mac => s.loading_mac,
        Pane::Drive => s.loading_drive,
    };
    let selected = list.iter().filter(|e| e.selected).count();
    let shown_selected = visible.iter().filter(|&&i| list[i].selected).count();

    let mut counts = if visible.len() == list.len() {
        plural(list.len(), "episode")
    } else {
        format!("{} of {}", visible.len(), plural(list.len(), "episode"))
    };
    if selected > 0 {
        counts = format!("{counts} · {selected} selected");
        if selected > shown_selected {
            counts = format!("{counts}, {} hidden", selected - shown_selected);
        }
    }
    if loading && list.is_empty() {
        counts = "Loading…".into();
    }
    if p == Pane::Mac && list.is_empty() && s.mac_error.is_some() {
        counts = "Can’t read the library".into();
    }
    if p == Pane::Drive && s.current_drive.is_none() {
        counts = if s.scanning || s.loading_drive {
            "Looking for drives…".into()
        } else if s.drives.is_empty() {
            "Not connected".into()
        } else {
            "No drive selected".into()
        };
    }

    let all_state = if shown_selected == 0 {
        Check::Off
    } else if shown_selected == visible.len() {
        Check::On
    } else {
        Check::Mixed
    };
    let can_select = !visible.is_empty();
    let mut all = checkbox(c, "select-all", all_state)
        .label(if all_state == Check::On {
            "Deselect all"
        } else {
            "Select all"
        })
        .help(if all_state == Check::On {
            "Deselect all"
        } else {
            "Select all"
        })
        .help_keys(["⌘", "A"]);
    if can_select {
        all = all.on_press(move |s: &mut State| {
            s.focused = p;
            keys::toggle_all(s, p);
        });
    } else {
        all = all.opacity(0.35).disabled(true);
    }

    let mut head = row()
        .key("head")
        .w_full()
        .h(50.0)
        .pl(14.0)
        .pr(10.0)
        .gap(12.0)
        .center_y()
        .child(all)
        .children((!compact).then(|| icon(glyph, 15.0).color(c.text_secondary)))
        .child(
            col()
                .key("title")
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    label(title.clone(), ts(13.5, 650.0), c.text)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    label(
                        counts,
                        tnum(11.5, 500.0),
                        if selected > 0 { c.accent } else { c.text_dim },
                    )
                    .key("counts")
                    .min_w(0.0)
                    .truncate(),
                ),
        );
    if p == Pane::Mac {
        let has_drive = s.current_drive.is_some();
        let any_new = visible
            .iter()
            .any(|&i| !list[i].on_drive && !list[i].selected);
        let any_synced = list.iter().any(|e| e.on_drive);
        head = head
            .child(chip(
                c,
                "select-new",
                "Select new",
                compact.then_some(&icons::SELECT_NEW),
                None,
                has_drive && !s.loading_drive && s.drive_error.is_none() && any_new,
                "Select every episode that isn't on the drive yet",
                |s, _| keys::select_new(s),
            ))
            .child(chip(
                c,
                "hide-synced",
                "Hide synced",
                compact.then_some(&icons::EYE_OFF),
                Some(s.hide_synced),
                s.hide_synced || (has_drive && any_synced),
                "Hide episodes that are already on the drive",
                |s, _| logic::toggle_hide_synced(s),
            ));
    }

    let looking = p == Pane::Drive && s.current_drive.is_none() && (s.scanning || s.loading_drive);
    let body = if p == Pane::Mac
        && list.is_empty()
        && let Some(err) = &s.mac_error
    {
        library_error(c, err)
    } else if p == Pane::Drive
        && list.is_empty()
        && !loading
        && let (Some(err), Some(d)) = (&s.drive_error, &s.current_drive)
    {
        drive_error(c, &d.name, err)
    } else if (loading && list.is_empty() && !(p == Pane::Drive && s.current_drive.is_none()))
        || looking
    {
        centered(
            &format!("{key}-loading"),
            col()
                .gap(12.0)
                .center()
                .child(spinner("spinner", c.accent))
                .child(label(
                    if looking {
                        "Looking for drives…"
                    } else {
                        "Loading…"
                    },
                    ts(13.0, 500.0),
                    c.text_secondary,
                )),
        )
    } else if visible.is_empty() {
        empty_state(s, c, p, key, glyph, list.is_empty())
    } else {
        // Rows lay out at once: text re-truncates for the final width immediately, so a row that
        // glided there on the pane's spring would run its title over the size column on the way.
        let cursor_key = if visible.contains(&s.index(p)) {
            row_key(p, s.index(p))
        } else {
            String::new()
        };
        let mut rows = col()
            .key(list_key(p))
            .role("listbox")
            .label(title.clone())
            .multiselectable(true)
            .focusable(true)
            .active_descendant(cursor_key)
            .on_focus_change(move |s: &mut State, on: bool, _tx: &mut Tx| {
                if on {
                    s.focused = p;
                }
            })
            // The focused list takes the same keys as the window (Space would press it).
            .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                s.focused = p;
                keys::on_key(s, ev, tx)
            })
            .w_full()
            .px(6.0)
            .py(6.0)
            .gap(2.0)
            .motion(Spring::NONE);
        let cursor = s.index(p);
        let ring = focused && s.keyboard_nav && s.view == AppView::Normal;
        for &i in &visible {
            rows = rows.child(episode_row(
                s,
                c,
                p,
                i,
                &list[i],
                ring && i == cursor,
                compact,
            ));
        }
        col()
            .key(format!("{key}-scroll"))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(14.0)
            .scroll_margin(8.0)
            .on_layout(move |s: &mut State, r: [f32; 4]| {
                if s.focused == p {
                    s.page_rows = ((r[3] / (ROW_H + 2.0)).floor() as usize).max(1);
                }
            })
            .child(rows)
            .scroll_bar_styled(scroll_bar_style(c))
    };

    col()
        .key(format!("pane-{key}"))
        .role("region")
        .label(title)
        .min_w(0.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(c.surface)
        .border(
            1.0,
            if focused {
                c.border_focused.alpha(0.55)
            } else {
                c.border.alpha(0.8)
            },
        )
        .motion(Spring::new(0.32, 0.0))
        .on_press(move |s: &mut State| {
            if s.view == AppView::Normal {
                s.focused = p;
            }
        })
        .child(head)
        .child(el().key("rule").w_full().h(1.0).fill(c.border.alpha(0.6)))
        .child(body)
}

fn empty_state(
    s: &State,
    c: &Colors,
    p: Pane,
    key: &str,
    glyph: &'static rune::Icon,
    none_at_all: bool,
) -> El {
    let drive_name = s.current_drive.as_ref().map(|d| d.name.clone());
    let query = s.search.text.trim().to_string();
    let (heading, hint, action): (String, String, Option<El>) = if !none_at_all {
        if !query.is_empty() {
            (
                "No matches".into(),
                format!("Nothing here matches “{query}”."),
                Some(button(
                    c,
                    "clear-search",
                    "Clear search",
                    None,
                    Kind::Secondary,
                    true,
                    |s, _| keys::clear_search(s),
                )),
            )
        } else {
            (
                format!("Everything is on {}", drive_name.unwrap_or_default()),
                "Every downloaded episode is already on the drive.".into(),
                Some(button(
                    c,
                    "show-synced",
                    "Show all",
                    None,
                    Kind::Secondary,
                    true,
                    |s, _| logic::toggle_hide_synced(s),
                )),
            )
        }
    } else {
        match p {
            Pane::Mac => (
                "No downloaded episodes".into(),
                "Download episodes in Apple Podcasts. They show up here on their own.".into(),
                None,
            ),
            Pane::Drive if s.current_drive.is_none() && s.drives.is_empty() => (
                "No drive connected".into(),
                "Plug in a USB drive or music player.".into(),
                None,
            ),
            Pane::Drive if s.current_drive.is_none() => (
                "No drive selected".into(),
                format!("{} connected.", plural(s.drives.len(), "drive")),
                Some(button(
                    c,
                    "choose-drive",
                    "Choose Drive",
                    Some(&icons::DRIVE),
                    Kind::Secondary,
                    !s.busy(),
                    |s, _| keys::open_drives(s),
                )),
            ),
            Pane::Drive => (
                format!("Nothing on {} yet", drive_name.unwrap_or_default()),
                "Select episodes in your library, then click Sync.".into(),
                None,
            ),
        }
    };
    let mut content = col()
        .w_full()
        .gap(6.0)
        .center()
        .child(icon(glyph, 28.0).color(c.text_dim))
        .child(
            label(heading, ts(14.0, 650.0), c.text)
                .w_full()
                .wrap()
                .align(Align::Center),
        )
        .child(
            label(hint, ts(12.5, 450.0), c.text_secondary)
                .w_full()
                .wrap()
                .align(Align::Center),
        );
    if let Some(a) = action {
        content = content.child(el().h(6.0)).child(a);
    }
    centered(&format!("{key}-empty"), content)
}

/// Where the list would be when the library can't be read: what's wrong and how to fix it.
fn library_error(c: &Colors, err: &str) -> El {
    let missing = err.starts_with("Podcasts library not found");
    let (heading, hint) = if missing {
        (
            "Apple Podcasts library not found",
            "Open Apple Podcasts and download an episode. Castoff picks it up on its own.",
        )
    } else {
        (
            "Castoff can’t read your Podcasts library",
            "Turn on Castoff under Full Disk Access in Privacy & Security. The list fills in on its own once it can.",
        )
    };
    let mut content = col()
        .w_full()
        .max_w(420.0)
        .gap(8.0)
        .center()
        .child(icon(&icons::WARNING, 28.0).color(c.warning))
        .child(
            label(heading, ts(14.0, 650.0), c.text)
                .w_full()
                .wrap()
                .align(Align::Center),
        )
        .child(
            label(hint, ts(12.5, 450.0), c.text_secondary)
                .w_full()
                .wrap()
                .align(Align::Center),
        );
    if !missing {
        content = content.child(el().h(4.0)).child(button(
            c,
            "open-privacy",
            "Open Privacy Settings",
            None,
            Kind::Primary,
            true,
            |s, tx| {
                let url =
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";
                if let Err(e) = tx.open_url(url) {
                    s.log(
                        format!("Could not open System Settings: {e:?}"),
                        Level::Error,
                    );
                }
            },
        ));
    }
    content = content.child(
        // The technical part only: the hint above already says what to do.
        label(
            err.split(" If macOS blocked access").next().unwrap_or(err),
            ts(11.5, 450.0),
            c.text_dim,
        )
        .key("library-error-detail")
        .w_full()
        .wrap_anywhere()
        .max_lines(4)
        .align(Align::Center)
        .selectable(true),
    );
    centered("mac-error", content)
}

/// Where the drive's list would be when it couldn't be read.
fn drive_error(c: &Colors, name: &str, err: &str) -> El {
    let content = col()
        .w_full()
        .max_w(420.0)
        .gap(8.0)
        .center()
        .child(icon(&icons::WARNING, 28.0).color(c.warning))
        .child(
            label(format!("Can’t read {name}"), ts(14.0, 650.0), c.text)
                .w_full()
                .wrap()
                .align(Align::Center),
        )
        .child(
            label(
                "Check that it’s plugged in and unlocked, then try again. Syncing waits until it can be read.",
                ts(12.5, 450.0),
                c.text_secondary,
            )
            .w_full()
            .wrap()
            .align(Align::Center),
        )
        .child(el().h(4.0))
        .child(button(
            c,
            "retry-drive",
            "Try Again",
            Some(&icons::REFRESH),
            Kind::Secondary,
            true,
            |s, tx| {
                keys::command(s, "r", tx);
            },
        ))
        .child(
            label(err.to_string(), ts(11.5, 450.0), c.text_dim)
                .key("drive-error-detail")
                .w_full()
                .wrap_anywhere()
                .max_lines(3)
                .align(Align::Center)
                .selectable(true),
        );
    centered("drive-error", content)
}

fn centered(key: &str, content: El) -> El {
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .padding(20.0)
        .child(content)
}

/// An episode's second line: "show • date • duration".
pub fn describe(ep: &Episode) -> String {
    describe_parts(ep).join(" • ")
}

fn describe_parts(ep: &Episode) -> Vec<String> {
    let mut parts = vec![ep.show_name.clone()];
    if let Some(p) = ep.published.filter(|p| *p != 0) {
        parts.push(format_date(p));
    }
    if ep.duration_secs > 0.0 {
        parts.push(format_duration(ep.duration_secs));
    }
    parts
}

fn episode_row(
    s: &State,
    c: &Colors,
    p: Pane,
    i: usize,
    ep: &Episode,
    cursor: bool,
    compact: bool,
) -> El {
    let sel = ep.selected;
    let check = checkbox(c, "check", if sel { Check::On } else { Check::Off })
        .label(format!("Select {}", ep.title))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            // The second click of a double-click would undo the first.
            if tx.press_clicks() < 2 {
                keys::click_row(s, p, i);
            }
        })
        .on_press_with(Mods::SHIFT, move |s: &mut State| {
            keys::shift_click_row(s, p, i)
        });
    let mut spoken = vec![
        ep.title.clone(),
        ep.show_name.clone(),
        format_bytes(ep.file_size),
    ];
    if p == Pane::Mac && ep.on_drive {
        spoken.push("on the drive".into());
    }

    let mut title = row().gap(8.0).center_y().min_w(0.0).child(
        label(ep.title.clone(), ts(13.5, 600.0), c.text)
            .min_w(0.0)
            .truncate()
            .help_when_truncated(ep.title.clone()),
    );
    if p == Pane::Mac && ep.on_drive {
        title = title.child(
            row()
                .key("on-drive")
                .gap(3.0)
                .center_y()
                .px(6.0)
                .h(18.0)
                .radius(9.0)
                .fill(c.success.alpha(0.1))
                .help(format!(
                    "Already on {}",
                    s.current_drive.as_ref().map_or("the drive", |d| &d.name)
                ))
                .child(icon(&icons::CHECK, 11.0).color(c.success))
                .child(label("On drive", ts(10.5, 650.0), c.success)),
        );
    }

    let bg = if sel {
        c.accent.alpha(0.13)
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(row_key(p, i))
        .w_full()
        .h(ROW_H)
        .pl(10.0)
        .pr(12.0)
        .gap(12.0)
        .center_y()
        .radius(8.0)
        .fill(bg)
        .border(
            1.0,
            if cursor {
                c.accent.alpha(0.6)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover(c.hover)
        .press(c.press)
        .role("option")
        .a11y_selected(sel)
        .label(spoken.join(", "))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if tx.press_clicks() < 2 {
                keys::click_row(s, p, i);
            }
            tx.focus(list_key(p), false);
        })
        .on_press_with(Mods::SHIFT, move |s: &mut State, tx: &mut Tx| {
            keys::shift_click_row(s, p, i);
            tx.focus(list_key(p), false);
        })
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| {
            row_menu(s, p, i, at, tx)
        })
        .child(check)
        .child(
            col()
                .key("text")
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(title)
                .child(
                    label(
                        if compact {
                            let mut parts = describe_parts(ep);
                            parts.insert(1.min(parts.len()), format_bytes(ep.file_size));
                            parts.join(" • ")
                        } else {
                            describe(ep)
                        },
                        ts(12.0, 450.0),
                        c.text_secondary,
                    )
                    .min_w(0.0)
                    .truncate(),
                ),
        )
        .children(
            (!compact).then(|| {
                label(format_bytes(ep.file_size), tnum(11.5, 500.0), c.text_dim).key("size")
            }),
        )
}

/// The right-click menu on a row. As in Finder, it acts on the checked rows when the row is one
/// of them, and on that row alone when it isn't.
fn row_menu(s: &mut State, p: Pane, i: usize, at: PointerPress, tx: &mut Tx) {
    if s.view != AppView::Normal {
        return;
    }
    let Some(ep) = s.list(p).get(i).cloned() else {
        return;
    };
    keys::context_row(s, p, i);
    let drive = s
        .current_drive
        .as_ref()
        .map_or_else(|| "Drive".to_string(), |d| d.name.clone());
    let mut menu = PopupMenu::new()
        .item(PopupItem::new(
            "toggle",
            if ep.selected { "Deselect" } else { "Select" },
        ))
        .item(PopupItem::new(
            "show",
            format!("Select All from “{}”", ep.show_name),
        ))
        .separator();
    menu = match (p, ep.selected) {
        (Pane::Mac, true) => {
            let n = s.to_copy().count();
            menu.item(
                PopupItem::new(
                    "sync",
                    if n > 0 {
                        format!("Sync {} to {drive}", plural(n, "Episode"))
                    } else {
                        "Sync Selected".to_string()
                    },
                )
                .enabled(s.can_change_drive() && n > 0),
            )
        }
        (Pane::Mac, false) => menu.item(
            PopupItem::new("sync-one", format!("Sync This Episode to {drive}"))
                .enabled(s.can_change_drive() && !ep.on_drive),
        ),
        (Pane::Drive, true) => {
            let n = s.drive_eps.iter().filter(|e| e.selected).count();
            menu.item(
                PopupItem::new(
                    "delete",
                    format!("Delete {} from Drive…", plural(n, "Episode")),
                )
                .destructive(true)
                .enabled(s.can_change_drive()),
            )
        }
        (Pane::Drive, false) => menu.item(
            PopupItem::new("delete-one", "Delete This Episode from Drive…")
                .destructive(true)
                .enabled(s.can_change_drive()),
        ),
    };
    menu = menu
        .separator()
        .item(PopupItem::new("reveal", "Show in Finder"));
    tx.popup_menu(
        menu,
        at,
        move |s: &mut State, pick: Option<&str>, tx: &mut Tx| {
            let before = s.view;
            match pick {
                // By id: the list may have changed while the menu was open.
                Some("toggle") => {
                    if let Some(i) = s.list(p).iter().position(|e| e.id == ep.id) {
                        keys::toggle_selection(s, p, i);
                    }
                }
                Some("show") => keys::select_show(s, p, &ep.show_name),
                Some("sync") => logic::sync_selected(s),
                Some("sync-one") => logic::start_sync(s, vec![ep.clone()]),
                Some("delete") => logic::ask_delete(s),
                Some("delete-one") => logic::ask_delete_these(s, vec![ep.clone()]),
                Some("reveal") => {
                    if let Err(e) = tx.reveal_path(&ep.file_path) {
                        s.log(format!("Could not show the file: {e:?}"), Level::Error);
                    }
                }
                _ => {}
            }
            keys::note_dialog(s, before, tx);
        },
    );
}

// ---------------------------------------------------------------------------------------------
// The action bar and toasts

/// A drive's storage as a bar: used, then what the selection would add.
fn storage_meter(s: &State, c: &Colors, d: &Drive, width: f32) -> El {
    let total = d.total_space.max(1) as f32;
    let free = d.free_space;
    let adding = s.bytes_to_copy();
    let removing: u64 = s
        .drive_eps
        .iter()
        .filter(|e| e.selected)
        .map(|e| e.file_size)
        .sum();
    let short = s.shortfall();

    let mut line = row()
        .key("storage-text")
        .gap(6.0)
        .center_y()
        .child(label(d.name.clone(), ts(12.5, 650.0), c.text).truncate())
        .child(
            label(
                match free {
                    Some(f) => format!(
                        "{} free of {}",
                        format_bytes(f),
                        format_bytes(d.total_space)
                    ),
                    None => format!("{} · free space unknown", format_bytes(d.total_space)),
                },
                tnum(12.0, 500.0),
                c.text_secondary,
            )
            .truncate(),
        );
    if let Some(n) = short {
        line = line.child(
            label(
                format!("· needs {} more", format_bytes(n)),
                tnum(12.0, 650.0),
                c.error,
            )
            .key("shortfall"),
        );
    } else if adding > 0 {
        line = line.child(label(
            format!("· +{}", format_bytes(adding)),
            tnum(12.0, 600.0),
            c.accent,
        ));
    }
    if removing > 0 {
        line = line.child(label(
            format!("· −{}", format_bytes(removing)),
            tnum(12.0, 600.0),
            c.error,
        ));
    }

    let mut bar = row()
        .key("storage-bar")
        .role("progressbar")
        .label(format!("Storage on {}", d.name))
        .w(width)
        .h(6.0)
        .radius(3.0)
        .fill(c.progress_empty)
        .clip_rounded(3.0);
    if let Some(f) = free {
        let used = (total - f as f32) / total;
        bar = bar
            .range_value(f64::from(used.clamp(0.0, 1.0)) * 100.0, 0.0, 100.0)
            .a11y_value(format!(
                "{} free of {}",
                format_bytes(f),
                format_bytes(d.total_space)
            ));
        let used_kept = (total - f as f32 - removing as f32).max(0.0) / total;
        let add = (adding as f32 / total).min(1.0 - used);
        bar = bar
            .child(
                el().w(width * used_kept.clamp(0.0, 1.0))
                    .h(6.0)
                    .fill(c.text_dim),
            )
            .child(
                el().w(width * (used - used_kept).clamp(0.0, 1.0))
                    .h(6.0)
                    .fill(c.error.alpha(0.7)),
            )
            .child(
                el().w(width * add.max(0.0))
                    .h(6.0)
                    .fill(if short.is_some() { c.error } else { c.accent }),
            );
    }
    col()
        .key("storage")
        .min_w(0.0)
        .shrink()
        .gap(6.0)
        .child(line)
        .child(bar)
}

fn action_bar(s: &State, c: &Colors, width: f32) -> El {
    let bar = row()
        .key("action-bar")
        .w_full()
        .h(64.0)
        .px(18.0)
        .gap(14.0)
        .center_y();
    if s.syncing() {
        return bar.child(sync_progress(s, c));
    }
    if s.deleting || s.ejecting || s.eject_pending {
        let drive = s
            .current_drive
            .as_ref()
            .map_or("the drive", |d| d.name.as_str());
        let what = if s.deleting {
            let drive = s.doomed_drive.as_ref().map_or(drive, |d| d.name.as_str());
            format!(
                "Deleting {} from {drive}…",
                plural(s.doomed.len(), "episode")
            )
        } else {
            let name = if s.ejecting {
                s.eject_name.as_str()
            } else {
                drive
            };
            format!("Ejecting {name}…")
        };
        return bar.child(
            row()
                .key("working")
                .gap(12.0)
                .center_y()
                .role("status")
                .label(what.clone())
                .child(spinner("spinner", c.accent))
                .child(label(what, ts(12.5, 600.0), c.text))
                // Waiting on a drive list that may never finish: the wait can be called off.
                .children(s.eject_pending.then(|| {
                    button(
                        c,
                        "cancel-eject",
                        "Cancel",
                        None,
                        Kind::Quiet,
                        true,
                        |s, _| logic::cancel_eject(s),
                    )
                })),
        );
    }
    let left = match &s.current_drive {
        Some(d) => storage_meter(s, c, d, (width * 0.28).clamp(140.0, 320.0)),
        None => label(
            if s.scanning || s.loading_drive {
                "Looking for drives…"
            } else if s.drives.is_empty() {
                "Plug in a drive to sync episodes to it"
            } else {
                "Choose a drive to sync episodes to"
            },
            ts(12.5, 500.0),
            c.text_secondary,
        )
        .min_w(0.0)
        .truncate(),
    };

    let to_delete = s.drive_eps.iter().filter(|e| e.selected).count();
    let selected = s.mac.iter().filter(|e| e.selected).count();
    let to_copy = s.to_copy().count();
    let mut buttons = row().key("actions").gap(8.0).center_y();
    if to_delete > 0 {
        buttons = buttons.child(
            button(
                c,
                "delete-button",
                format!("Delete {}", to_delete),
                Some(&icons::TRASH),
                Kind::Secondary,
                s.can_change_drive(),
                |s, _| logic::ask_delete(s),
            )
            .help("Delete the selected episodes from the drive")
            .help_keys(["⌘", "⌫"]),
        );
    }
    let sync_label = match to_copy {
        0 => "Sync".to_string(),
        n => format!("Sync {}", plural(n, "episode")),
    };
    let can_sync = s.can_change_drive() && to_copy > 0 && s.shortfall().is_none();
    let help = if s.current_drive.is_none() {
        "Choose a drive first"
    } else if s.loading_drive {
        "Reading the drive…"
    } else if selected == 0 {
        "Select episodes in your library to copy them to the drive"
    } else if to_copy == 0 {
        "Everything selected is already on the drive"
    } else if s.shortfall().is_some() {
        "Not enough space on the drive"
    } else {
        "Copy the selected episodes to the drive"
    };
    buttons = buttons.child(
        button(
            c,
            "sync-button",
            sync_label,
            Some(&icons::SYNC),
            Kind::Primary,
            can_sync,
            |s, _| logic::sync_selected(s),
        )
        .help(help)
        .help_keys(["⌘", "↩"]),
    );

    bar.child(left).child(el().grow(1.0)).child(buttons)
}

/// `calculateProgress`: bytes when known, else files.
pub fn progress_fraction(s: &State) -> f32 {
    let p = &s.progress;
    if p.total_bytes > 0 {
        (p.bytes_transferred as f64 / p.total_bytes as f64).clamp(0.0, 1.0) as f32
    } else if p.total_files > 0 {
        (p.files_done as f64 / p.total_files as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn eta(s: &State) -> Option<String> {
    let p = &s.progress;
    if p.speed <= 0.0 || p.total_bytes == 0 || p.bytes_transferred >= p.total_bytes {
        return None;
    }
    let secs = ((p.total_bytes - p.bytes_transferred) as f64 / p.speed).ceil() as u64;
    Some(if secs < 60 {
        format!("{secs} s left")
    } else {
        format!("{} min left", secs.div_ceil(60))
    })
}

fn sync_progress(s: &State, c: &Colors) -> El {
    let p = &s.progress;
    let frac = progress_fraction(s);
    let pct = (frac * 100.0).round() as u32;
    let file = if p.current_file.is_empty() {
        "Preparing…"
    } else {
        p.current_file.as_str()
    };
    let drive = s.sync_drive.as_ref().map_or("drive", |d| d.name.as_str());
    let heading = if p.total_files > 0 {
        format!(
            "Copying {} of {} to {drive}",
            (p.files_done + 1).min(p.total_files),
            p.total_files
        )
    } else {
        format!("Syncing to {drive}")
    };
    let mut stats = vec![format!("{pct}%")];
    if p.total_bytes > 0 {
        stats.push(format!(
            "{} of {}",
            format_bytes(p.bytes_transferred),
            format_bytes(p.total_bytes)
        ));
    }
    if p.speed > 0.0 {
        stats.push(format_speed(p.speed));
    }
    if let Some(e) = eta(s) {
        stats.push(e);
    }
    row()
        .key("transfer")
        .w_full()
        .gap(14.0)
        .center_y()
        .role("progressbar")
        .label(heading.clone())
        .range_value(f64::from(pct), 0.0, 100.0)
        .a11y_value(stats.join(", "))
        .child(spinner("spinner", c.accent))
        .child(
            col()
                .key("transfer-body")
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row()
                        .key("file")
                        .gap(8.0)
                        .center_y()
                        .min_w(0.0)
                        .child(label(heading, ts(12.5, 650.0), c.text))
                        .child(
                            label(file.to_string(), ts(12.5, 500.0), c.text_secondary)
                                .min_w(0.0)
                                .truncate_middle(),
                        )
                        .child(el().grow(1.0))
                        .child(
                            label(stats.join(" · "), tnum(12.0, 500.0), c.text_secondary)
                                .key("stats"),
                        ),
                )
                .child(
                    el().key("track")
                        .w_full()
                        .h(6.0)
                        .radius(3.0)
                        .fill(c.progress_empty)
                        .child(
                            el().key("fill")
                                .w_frac(frac.max(0.0))
                                .h(6.0)
                                .radius(3.0)
                                .gradient(c.progress, c.progress.mix(c.accent, 0.35))
                                .motion(Spring::new(0.35, 0.0)),
                        ),
                ),
        )
        .child(if s.stopping() {
            button(
                c,
                "cancel-sync",
                "Stopping…",
                None,
                Kind::Secondary,
                false,
                |_, _| {},
            )
        } else {
            button(
                c,
                "cancel-sync",
                "Cancel",
                None,
                Kind::Secondary,
                true,
                |s, _| logic::cancel_sync(s),
            )
            .help("Stop copying; partial files are removed")
            .help_keys(["⌘", "."])
        })
}

fn toast(c: &Colors, t: &crate::state::Toast) -> El {
    let (glyph, tint) = match t.level {
        Level::Error => (&icons::WARNING, c.error),
        Level::Warn => (&icons::WARNING, c.warning),
        Level::Info => (&icons::INFO, c.status_app),
        Level::Success => (&icons::CHECK, c.success),
    };
    let mut r = row()
        .key(format!("toast-{}", t.id))
        .gap(10.0)
        .center_y()
        .pl(14.0)
        .pr(6.0)
        .h(42.0)
        .max_w(560.0)
        .radius(12.0)
        .fill(c.element)
        .border(1.0, tint.alpha(0.45))
        .shadow(10.0, 28.0, c.shadow)
        .role(if t.level == Level::Error {
            "alert"
        } else {
            "status"
        })
        .on_hover_change(|s: &mut State, on: bool, _tx: &mut Tx| s.toast_hover = on)
        .anchored("action-bar", Side::Top, Align::Center, 4.0)
        .transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()))
        .child(icon(glyph, 16.0).color(tint))
        .child(
            label(t.message.clone(), ts(13.0, 550.0), c.text)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(ToastAction::Eject(id)) = t.action.clone() {
        r = r.child(button(
            c,
            "toast-eject",
            "Eject",
            Some(&icons::EJECT),
            Kind::Quiet,
            true,
            move |s, _| {
                s.toast = None;
                logic::eject_by_id(s, &id);
            },
        ));
    }
    r.child(
        el().key("toast-close")
            .size(26.0, 26.0)
            .radius(7.0)
            .center()
            .hover(c.hover_strong)
            .role("button")
            .label("Dismiss")
            .focusable(true)
            .keyboard_focus_only()
            .on_press(|s: &mut State| s.toast = None)
            .child(icon(&icons::CLOSE, 13.0).color(c.text_dim)),
    )
}

// ---------------------------------------------------------------------------------------------
// Menus and dialogs

fn close_overlay(s: &mut State, _tx: &mut Tx) {
    keys::close_overlay(s);
}

/// A menu under its toolbar button; a click anywhere else closes it.
fn popover(root: El, c: &Colors, key: &str, anchor: &str, panel: El) -> El {
    root.child(
        el().key(format!("{key}-scrim"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .a11y_hidden()
            .on_press(close_overlay),
    )
    .child(
        panel
            .radius(12.0)
            .fill(c.popup_bg)
            .border(1.0, c.border)
            .shadow(14.0, 40.0, c.shadow)
            .anchored_fit(anchor, Side::Bottom, Align::End, 6.0)
            .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
            .modal_tx(true, close_overlay),
    )
}

/// A dialog over a dimmed window.
/// A dialog over the window. An alert (`click_outside` false) closes only through its buttons
/// and keys, as a Mac alert does.
fn dialog(root: El, c: &Colors, key: &str, click_outside: bool, panel: El) -> El {
    let panel = panel
        .radius(14.0)
        .fill(c.popup_bg)
        .border(1.0, c.border)
        .shadow(18.0, 48.0, c.shadow)
        .shadow(2.0, 6.0, c.shadow.alpha(0.3))
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .modal_tx(click_outside, close_overlay);
    root.child(
        el().key(format!("{key}-scrim"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(c.scrim)
            .transition(Transition::opacity())
            .a11y_hidden(),
    )
    .child(
        el().key(format!("{key}-layer"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(24.0)
            .center()
            .child(panel),
    )
}

fn menu_header(c: &Colors, title: &str, extra: Option<El>) -> El {
    let mut r = row()
        .key("menu-head")
        .w_full()
        .pl(16.0)
        .pr(8.0)
        .pt(10.0)
        .pb(6.0)
        .center_y()
        .child(label(title.to_string(), ts(12.0, 700.0).tracking(0.3), c.text_dim).grow(1.0));
    if let Some(e) = extra {
        r = r.child(e);
    }
    r
}

/// The rows of a menu or the log, as one Tab stop that opens with the focus: arrows and Return
/// act on its highlighted row (`cursor`), whatever buttons share the panel. That highlight is
/// what shows the focus.
fn menu_list(rows: El, key: &'static str, name: &str, cursor: String) -> El {
    rows.key(key.to_string())
        .role("listbox")
        .label(name.to_string())
        .focusable(true)
        .autofocus()
        .no_focus_ring()
        .active_descendant(cursor)
        // Keys on a button inside a row (a drive's star) are that button's first.
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            tx.focused() == Some(key) && keys::on_key(s, ev, tx)
        })
}

/// A row in a menu: highlighted under the keyboard cursor and the pointer.
fn menu_row(c: &Colors, key: String, on: bool) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .py(6.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .fill(if on {
            c.accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .hover(c.hover_strong)
        .press(c.press)
        .role("option")
        .checked(on)
}

/// `formatDriveInfo`: "WALKMAN (21.4 GB free)".
pub fn drive_info(d: &Drive) -> String {
    match d.free_space {
        Some(free) => format!("{} ({} free)", d.name, format_bytes(free)),
        None => format!("{} (unknown free space)", d.name),
    }
}

fn drive_menu(s: &State, c: &Colors, size: (f32, f32)) -> El {
    let rescan = if s.scanning {
        el().key("rescan")
            .size(28.0, 28.0)
            .center()
            .child(spinner("spinner", c.text_dim))
    } else {
        icon_button(
            c,
            "rescan",
            &icons::REFRESH,
            "Look for drives again",
            &["⌘", "R"],
            true,
            |s, _| logic::scan_for_drives(s),
        )
    };
    let mut p = col()
        .key("drives-panel")
        .role("dialog")
        .label("Choose Drive")
        .w(400.0)
        .max_w_full()
        .child(menu_header(c, "DRIVES", Some(rescan)));
    if s.drives.is_empty() {
        let msg = if s.scanning {
            "Looking for drives…"
        } else {
            "No drives found. Plug in a USB drive or music player."
        };
        return p.child(
            col()
                .key("empty")
                .w_full()
                .px(20.0)
                .pt(10.0)
                .pb(22.0)
                .gap(8.0)
                .center()
                .child(icon(&icons::DRIVE, 26.0).color(c.text_dim))
                .child(
                    label(msg, ts(13.0, 500.0), c.text_secondary)
                        .w_full()
                        .wrap()
                        .align(Align::Center),
                ),
        );
    }
    let mut rows = menu_list(
        col(),
        keys::DRIVE_ITEMS,
        "Drives",
        format!("drive-item-{}", s.drive_menu_index),
    )
    .w_full()
    .gap(2.0)
    .px(6.0)
    .pb(6.0);
    for (i, d) in s.drives.iter().enumerate() {
        let on = i == s.drive_menu_index;
        let current = s.current_drive.as_ref().is_some_and(|x| x.id == d.id);
        let fav = s.is_favorite(d);
        let used = d
            .free_space
            .map(|f| 1.0 - f as f32 / d.total_space.max(1) as f32);
        let detail = match d.free_space {
            Some(f) => format!(
                "{} free of {}",
                format_bytes(f),
                format_bytes(d.total_space)
            ),
            None => format!("{} · free space unknown", format_bytes(d.total_space)),
        };
        let mut text_col = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(label(d.name.clone(), ts(13.5, 650.0), c.text).truncate())
                    .child(
                        label(
                            d.mount_point.display().to_string(),
                            ts(11.5, 450.0),
                            c.text_dim,
                        )
                        .truncate(),
                    ),
            )
            .child(label(detail, tnum(11.5, 500.0), c.text_secondary));
        if let Some(u) = used {
            text_col = text_col.child(
                el().key("usage")
                    .w(160.0)
                    .h(4.0)
                    .radius(2.0)
                    .fill(c.progress_empty)
                    .child(
                        el().w_frac(u.clamp(0.02, 1.0))
                            .h(4.0)
                            .radius(2.0)
                            .fill(if u > 0.9 { c.warning } else { c.progress }),
                    ),
            );
        }
        let id = d.id.clone();
        let star = el()
            .key("fav")
            .size(28.0, 28.0)
            .radius(7.0)
            .center()
            .hover(c.hover_strong)
            .role("checkbox")
            .checked(fav)
            .label("Favourite")
            .focusable(true)
            .keyboard_focus_only()
            .help(if fav {
                "Favourite: chosen automatically when connected"
            } else {
                "Make this a favourite, chosen automatically when connected"
            })
            .on_press(move |s: &mut State| logic::toggle_favorite(s, &id))
            .child(if fav {
                icon(&icons::STAR, 15.0).color(c.footer_key)
            } else {
                icon(&icons::STAR_OUTLINE, 15.0).color(c.text_dim)
            });
        rows = rows.child(
            menu_row(c, format!("drive-item-{i}"), on)
                .label(if current {
                    format!("{}, current drive", drive_info(d))
                } else {
                    drive_info(d)
                })
                .on_press(move |s: &mut State| keys::choose_drive(s, i))
                .child(el().size(16.0, 16.0).center().child(if current {
                    icon(&icons::CHECK, 15.0).color(c.accent)
                } else {
                    icon(&icons::DRIVE, 15.0).color(c.text_dim)
                }))
                .child(text_col)
                .child(star),
        );
    }
    p = p.child(
        col()
            .key("drive-scroll")
            .w_full()
            .max_h((size.1 * 0.6).max(160.0))
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar_styled(scroll_bar_style(c)),
    );
    p
}

fn section(c: &Colors, key: &str, title: &str) -> El {
    label(title.to_string(), ts(11.0, 650.0).tracking(0.3), c.text_dim)
        .key(key.to_string())
        .pl(36.0)
        .pt(8.0)
        .pb(2.0)
}

fn theme_menu(s: &State, c: &Colors, size: (f32, f32), dark: bool) -> El {
    let mut rows = menu_list(
        col(),
        keys::THEME_ITEMS,
        "Themes",
        format!("theme-item-{}", s.theme_menu_index),
    )
    .w_full()
    .gap(1.0)
    .px(6.0)
    .pb(6.0);
    let mut last_group = "";
    for (i, (name, pal)) in THEMES.iter().enumerate() {
        let group = match (i, is_light(pal)) {
            (0, _) => "",
            (_, true) => "Light",
            (_, false) => "Dark",
        };
        if group != last_group {
            rows = rows.child(section(c, &format!("section-{group}"), group));
            last_group = group;
        }
        let on = i == s.theme_menu_index;
        let k = Colors::of(name, dark);
        let mut sw = row().key("swatches").gap(3.0).center_y();
        for col_ in [
            k.background,
            k.accent,
            k.marker_selected,
            k.footer_key,
            k.success,
        ] {
            sw = sw.child(
                el().size(11.0, 11.0)
                    .radius(5.5)
                    .fill(col_)
                    .border(1.0, c.border.alpha(0.6)),
            );
        }
        let saved = *name == s.saved_theme;
        rows = rows.child(
            menu_row(c, format!("theme-item-{i}"), on)
                .min_h(34.0)
                .label(if saved {
                    format!("{name}, current theme")
                } else {
                    name.to_string()
                })
                .on_press(move |s: &mut State| keys::choose_theme(s, i))
                .child(el().size(16.0, 16.0).center().child(
                    icon(&icons::CHECK, 14.0).color(if saved {
                        c.accent
                    } else {
                        Color::TRANSPARENT
                    }),
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            label(
                                name.to_string(),
                                ts(13.0, if on { 650.0 } else { 550.0 }),
                                c.text,
                            )
                            .min_w(0.0)
                            .truncate(),
                        )
                        .children((i == 0).then(|| {
                            label("Follows Light or Dark mode", ts(11.0, 450.0), c.text_dim)
                                .min_w(0.0)
                                .truncate()
                        })),
                )
                .child(sw),
        );
    }
    col()
        .key("themes-panel")
        .role("dialog")
        .label("Theme")
        .w(320.0)
        .max_w_full()
        .child(menu_header(c, "THEME", None))
        .child(
            col()
                .key("theme-scroll")
                .w_full()
                .max_h((size.1 - 130.0).max(160.0))
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows)
                .scroll_bar_styled(scroll_bar_style(c)),
        )
}

fn dialog_title(c: &Colors, glyph: &'static rune::Icon, tint: Color, title: String) -> El {
    row()
        .key("title-row")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            el().size(30.0, 30.0)
                .radius(8.0)
                .center()
                .fill(tint.alpha(0.15))
                .child(icon(glyph, 16.0).color(tint)),
        )
        .child(
            label(title, ts(15.0, 700.0), c.text)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
}

fn confirm(s: &State, c: &Colors) -> El {
    let doomed = &s.doomed;
    let n = doomed.len();
    let bytes: u64 = doomed.iter().map(|e| e.file_size).sum();
    // The drive the files are on, whatever is current now.
    let drive = s
        .doomed_drive
        .as_ref()
        .map_or("the drive", |d| d.name.as_str());
    let mut list = col().key("doomed").w_full().gap(4.0);
    const SHOW: usize = 5;
    for e in doomed.iter().take(SHOW) {
        list = list.child(
            row()
                .gap(8.0)
                .center_y()
                .min_w(0.0)
                .child(el().size(4.0, 4.0).radius(2.0).fill(c.text_dim))
                .child(
                    label(e.title.clone(), ts(12.5, 550.0), c.text)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    label(e.show_name.clone(), ts(12.0, 450.0), c.text_dim)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    if n > SHOW {
        list = list.child(label(
            format!("and {} more", n - SHOW),
            ts(12.0, 500.0),
            c.text_secondary,
        ));
    }
    col()
        .key("confirm-panel")
        .role("alertdialog")
        .label("Confirm Delete")
        .w(460.0)
        .max_w_full()
        .padding(22.0)
        .gap(16.0)
        .child(dialog_title(
            c,
            &icons::TRASH,
            c.error,
            format!("Delete {} from {drive}?", plural(n, "episode")),
        ))
        .child(list)
        .child(
            label(
                format!(
                    "This frees {} on {drive} and can’t be undone.",
                    format_bytes(bytes)
                ),
                ts(12.5, 450.0),
                c.text_secondary,
            )
            .w_full()
            .wrap(),
        )
        .children((s.delete_orphans > 0).then(|| {
            row()
                .key("orphans")
                .w_full()
                .gap(8.0)
                .px(10.0)
                .py(8.0)
                .radius(8.0)
                .fill(c.warning.alpha(0.12))
                .child(icon(&icons::WARNING, 14.0).color(c.warning))
                .child(
                    label(
                        if s.delete_orphans == n {
                            if n == 1 {
                                "This episode isn’t in your Apple Podcasts downloads any more, so this is the only copy.".to_string()
                            } else {
                                "These episodes aren’t in your Apple Podcasts downloads any more, so these are the only copies.".to_string()
                            }
                        } else {
                            format!(
                                "{} of these {} in your Apple Podcasts downloads any more, so {} the only {}.",
                                s.delete_orphans,
                                if s.delete_orphans == 1 { "isn’t" } else { "aren’t" },
                                if s.delete_orphans == 1 { "that’s" } else { "those are" },
                                if s.delete_orphans == 1 { "copy" } else { "copies" },
                            )
                        },
                        ts(12.0, 500.0),
                        c.text,
                    )
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
                )
        }))
        .child(
            row()
                .key("buttons")
                .w_full()
                .gap(10.0)
                .justify_end()
                // The safe default on the right, where a Mac's default button sits; the
                // destructive one to its left, with its chord on it.
                .child(
                    button(
                        c,
                        "yes",
                        "Delete",
                        Some(&icons::TRASH),
                        Kind::Destructive,
                        true,
                        |s, _| logic::delete_selected(s),
                    )
                    .child(keycap(c, "⌘⌫"))
                    .help("Delete from the drive"),
                )
                .child(
                    button(
                        c,
                        "no",
                        "Cancel",
                        None,
                        Kind::Primary,
                        true,
                        |s, _| keys::close_overlay(s),
                    )
                    .autofocus()
                    .help_keys(["↩"]),
                ),
        )
}

/// A shortcut shown on a button, as a dimmed suffix.
fn keycap(c: &Colors, keys_: &str) -> El {
    label(keys_.to_string(), ts(12.0, 500.0), c.text_dim)
}

fn quit_confirm(s: &State, c: &Colors) -> El {
    let p = &s.progress;
    let drive = s
        .sync_drive
        .as_ref()
        .map_or("the drive", |d| d.name.as_str());
    let left = p.total_files.saturating_sub(p.files_done);
    col()
        .key("quit-panel")
        .role("alertdialog")
        .label("Stop syncing and quit?")
        .w(440.0)
        .max_w_full()
        .padding(22.0)
        .gap(16.0)
        .child(dialog_title(
            c,
            &icons::WARNING,
            c.warning,
            "Stop syncing and quit?".to_string(),
        ))
        .child(
            label(
                if left > 0 {
                    format!(
                        "Castoff is still copying {} to {drive}. Quitting stops the sync and removes the half-copied file; what's done stays on the drive.",
                        plural(left, "episode")
                    )
                } else {
                    format!("Castoff is still copying to {drive}. Quitting stops the sync and removes the half-copied file.")
                },
                ts(12.5, 450.0),
                c.text_secondary,
            )
            .w_full()
            .wrap(),
        )
        .child(
            row()
                .key("buttons")
                .w_full()
                .gap(10.0)
                .justify_end()
                .child(
                    button(
                        c,
                        "stop-and-quit",
                        "Stop and Quit",
                        None,
                        Kind::Destructive,
                        true,
                        |s, _| keys::stop_and_quit(s),
                    )
                    .child(keycap(c, "⌘Q")),
                )
                .child(
                    button(
                        c,
                        "keep-syncing",
                        "Keep Syncing",
                        None,
                        Kind::Primary,
                        true,
                        |s, _| keys::close_overlay(s),
                    )
                    .autofocus()
                    .help_keys(["↩"]),
                ),
        )
}

fn level_color(c: &Colors, level: Level) -> Color {
    match level {
        Level::Error => c.error,
        Level::Warn => c.warning,
        Level::Info | Level::Success => c.text_secondary,
    }
}

pub fn format_timestamp(ms: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_millis_opt(ms) {
        chrono::LocalResult::Single(t) => t.format("%H:%M:%S").to_string(),
        _ => "--:--:--".into(),
    }
}

fn debug_log(s: &State, c: &Colors, size: (f32, f32)) -> El {
    let w = (size.0 * 0.8).clamp(320.0, 900.0);
    let h = (size.1 * 0.8).max(240.0);
    let head = row()
        .key("log-head")
        .w_full()
        .pl(18.0)
        .pr(10.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::LOG, 16.0).color(c.text_secondary))
        .child(label("Activity Log", ts(14.0, 700.0), c.text).grow(1.0))
        .child(button(
            c,
            "copy-log",
            "Copy All",
            None,
            Kind::Secondary,
            !s.debug_messages.is_empty(),
            keys::copy_log,
        ))
        .child(icon_button(
            c,
            "close-log",
            &icons::CLOSE,
            "Close",
            &["esc"],
            true,
            |s, _| s.view = AppView::Normal,
        ));
    let mut p = col()
        .key("debug-panel")
        .role("dialog")
        .label("Activity Log")
        .w(w)
        .max_w_full()
        .h(h)
        .child(head)
        .child(el().w_full().h(1.0).fill(c.border.alpha(0.6)));
    if s.debug_messages.is_empty() {
        return p.child(col().key("empty").w_full().grow(1.0).center().child(label(
            "Nothing logged yet",
            ts(13.0, 500.0),
            c.text_secondary,
        )));
    }
    let mut rows = menu_list(
        col(),
        keys::DEBUG_ITEMS,
        "Log lines",
        format!("debug-item-{}", s.debug_menu_index),
    )
    .w_full()
    .py(6.0)
    .px(8.0);
    for (i, m) in s.debug_messages.iter().enumerate() {
        let m: &DebugMessage = m;
        let on = i == s.debug_menu_index;
        rows = rows.child(
            row()
                .key(format!("debug-item-{i}"))
                .w_full()
                .min_h(26.0)
                .px(8.0)
                .gap(10.0)
                .center_y()
                .radius(6.0)
                .fill(if on {
                    c.accent.alpha(0.12)
                } else {
                    Color::TRANSPARENT
                })
                .hover(c.hover_strong)
                .role("option")
                .checked(on)
                .help("Click to copy")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.debug_menu_index = i;
                    keys::copy_log_line(s, i, tx);
                })
                .child(label(
                    format_timestamp(m.timestamp),
                    mono(11.5, 500.0),
                    c.text_dim,
                ))
                .child(
                    label(
                        m.message.clone(),
                        mono(11.5, 500.0),
                        level_color(c, m.level),
                    )
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help_when_truncated(m.message.clone()),
                ),
        );
    }
    p = p.child(
        col()
            .key("debug-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            .child(rows)
            .scroll_bar_styled(scroll_bar_style(c)),
    );
    p
}
