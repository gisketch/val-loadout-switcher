//! The Loadout window.
//!
//! Performance note: GPUI only repaints when something calls `cx.notify()`. The status
//! poller notifies only when the status actually changes and nothing animates forever,
//! so an idle Loadout window costs ~nothing while you're in a match.

use crate::{
    ops,
    preview::{self, Preview},
    riot::{self, ClientState, Identity},
    store::{self, AppState, Profile},
    text_input::TextInput,
    theme,
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, ClickEvent, ClipboardItem, Context,
    Div, Entity, FocusHandle, Focusable, FontWeight, Hsla, KeyBinding, KeyDownEvent, Rgba,
    SharedString, Stateful, Task, Window, WindowControlArea, actions, div, ease_out_quint,
    linear_color_stop, linear_gradient, point, prelude::*, pulsating_between, px, svg,
};
use std::time::Duration;

actions!(loadout, [Confirm, Dismiss]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Confirm, None),
        KeyBinding::new("escape", Dismiss, None),
    ]);
}

// ---------------------------------------------------------------------------
// State

#[derive(Clone, PartialEq)]
enum Conn {
    Searching,
    NoClient,
    SignedOut,
    Ready(Identity),
}

#[derive(Clone, PartialEq)]
enum Busy {
    Applying(String),
    Capturing,
    Updating(String),
    Undoing,
}

#[derive(Clone, Copy, PartialEq)]
enum ToastKind {
    Success,
    Error,
    Info,
}

struct Toast {
    id: u64,
    kind: ToastKind,
    title: SharedString,
    body: Option<SharedString>,
}

#[derive(Clone, Copy, PartialEq)]
enum ConfirmKind {
    Delete,
    Overwrite,
}

struct NewProfile {
    input: Entity<TextInput>,
    hue: f32,
    error: Option<SharedString>,
}

struct Card {
    profile: Profile,
    preview: Preview,
}

impl Card {
    fn new(profile: Profile) -> Self {
        let preview = preview::summarize(&profile.settings);
        Self { profile, preview }
    }
}

pub struct Loadout {
    focus: FocusHandle,
    conn: Conn,
    valorant_running: bool,
    cards: Vec<Card>,
    state: AppState,
    busy: Option<Busy>,
    has_backup: bool,
    toast: Option<Toast>,
    toast_seq: u64,
    modal: Option<NewProfile>,
    confirm: Option<(String, ConfirmKind)>,
    _poll: Task<()>,
}

impl Loadout {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        Self {
            focus,
            conn: Conn::Searching,
            valorant_running: false,
            cards: store::load_profiles().into_iter().map(Card::new).collect(),
            state: store::load_state(),
            busy: None,
            has_backup: false,
            toast: None,
            toast_seq: 0,
            modal: None,
            confirm: None,
            _poll: Self::start_poll(cx),
        }
    }

    fn start_poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut known: Option<Identity> = None;
            loop {
                let prev = known.clone();
                let probe = cx
                    .background_executor()
                    .spawn(async move { riot::probe(prev.as_ref()) })
                    .await;
                known = match &probe.client {
                    ClientState::SignedIn(id) => Some(id.clone()),
                    _ => None,
                };
                // While a match is running, check far less often.
                let wait = if probe.valorant_running { 10_000 } else { 2_500 };
                if this.update(cx, |v, cx| v.on_probe(probe, cx)).is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(wait))
                    .await;
            }
        })
    }

    fn on_probe(&mut self, probe: riot::Probe, cx: &mut Context<Self>) {
        let conn = match probe.client {
            ClientState::NotRunning => Conn::NoClient,
            ClientState::SignedOut => Conn::SignedOut,
            ClientState::SignedIn(id) => Conn::Ready(id),
        };
        let account_changed = self.puuid() != puuid_of(&conn);
        if conn != self.conn || probe.valorant_running != self.valorant_running {
            self.conn = conn;
            self.valorant_running = probe.valorant_running;
            if account_changed {
                self.refresh_backup_flag();
            }
            cx.notify();
        }
    }

    // --- helpers ----------------------------------------------------------

    fn puuid(&self) -> Option<String> {
        puuid_of(&self.conn)
    }

    fn account_label(&self) -> String {
        match &self.conn {
            Conn::Ready(id) => id.display(),
            _ => "this account".into(),
        }
    }

    fn wearing(&self) -> Option<&String> {
        self.state.wearing.get(&self.puuid()?)
    }

    fn card(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.profile.id == id)
    }

    fn refresh_backup_flag(&mut self) {
        self.has_backup = self
            .puuid()
            .is_some_and(|p| store::latest_backup(&p).is_some());
    }

    /// Why switching is not possible right now, if it isn't.
    fn blocker(&self) -> Option<(&'static str, &'static str)> {
        match self.conn {
            Conn::Searching => Some(("Still looking for the Riot Client", "Give it a second.")),
            Conn::NoClient => Some((
                "Riot Client isn't open",
                "Open it and sign in to the account you want to set up.",
            )),
            Conn::SignedOut => Some((
                "Nobody's signed in",
                "Sign in to the Riot Client, then try again.",
            )),
            Conn::Ready(_) if self.valorant_running => Some((
                "Close VALORANT first",
                "The game saves its own settings when it exits and would undo the switch.",
            )),
            Conn::Ready(_) if self.busy.is_some() => {
                Some(("One sec…", "Loadout is still finishing the last thing."))
            }
            Conn::Ready(_) => None,
        }
    }

    fn save_state(&mut self) {
        if let Err(e) = store::save_state(&self.state) {
            self.toast_now(ToastKind::Error, "Couldn't save app state", Some(e.to_string()));
        }
    }

    fn toast(
        &mut self,
        kind: ToastKind,
        title: impl Into<SharedString>,
        body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_now(kind, title, body);
        let id = self.toast_seq;
        let ms = if kind == ToastKind::Error { 6500 } else { 4200 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.toast.as_ref().is_some_and(|t| t.id == id) {
                    v.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn toast_now(&mut self, kind: ToastKind, title: impl Into<SharedString>, body: Option<String>) {
        self.toast_seq += 1;
        self.toast = Some(Toast {
            id: self.toast_seq,
            kind,
            title: title.into(),
            body: body.map(Into::into),
        });
    }

    fn explain_blocker(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((title, body)) = self.blocker() {
            self.toast(ToastKind::Info, title, Some(body.to_string()), cx);
            true
        } else {
            false
        }
    }

    /// Run blocking `work` on a background thread, then `done` back on the UI thread.
    fn run<T: Send + 'static>(
        &mut self,
        busy: Busy,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + 'static,
    ) {
        self.busy = Some(busy);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            let _ = this.update(cx, |v, cx| {
                v.busy = None;
                done(v, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    // --- actions ----------------------------------------------------------

    fn apply(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm = None;
        if self.explain_blocker(cx) {
            return;
        }
        let Some(card) = self.card(&id) else { return };
        let profile = card.profile.clone();
        let name = profile.name.clone();
        let include_graphics = self.state.include_graphics;
        let was_wearing = self.wearing().cloned();
        self.run(
            Busy::Applying(id.clone()),
            cx,
            move || ops::apply(&profile, include_graphics, was_wearing),
            move |this, result, cx| match result {
                Ok(done) => {
                    this.state.wearing.insert(done.puuid, id);
                    this.save_state();
                    this.has_backup = true;
                    let extra = match done.graphics {
                        ops::Graphics::Applied => " Graphics included.",
                        ops::Graphics::NoLocalFolder => {
                            " Graphics will need one launch of this account on this PC first."
                        }
                        _ => "",
                    };
                    this.toast(
                        ToastKind::Success,
                        format!("{name}'s settings are on {}", done.account),
                        Some(format!("Launch VALORANT and you're set.{extra}")),
                        cx,
                    );
                }
                Err(e) => this.toast(ToastKind::Error, "Switch didn't go through", Some(e.to_string()), cx),
            },
        );
    }

    fn open_new_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.conn, Conn::Ready(_)) && self.busy.is_none() {
            let input = cx.new(|cx| TextInput::new("e.g. Ghe", cx));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            window.focus(&input.focus_handle(cx));
            let used: Vec<f32> = self.cards.iter().map(|c| c.profile.hue).collect();
            let hue = theme::HUES
                .iter()
                .copied()
                .find(|h| !used.iter().any(|u| (u - h).abs() < 0.01))
                .unwrap_or(theme::HUES[self.cards.len() % theme::HUES.len()]);
            self.modal = Some(NewProfile {
                input,
                hue,
                error: None,
            });
            cx.notify();
        } else {
            self.explain_blocker(cx);
        }
    }

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy == Some(Busy::Capturing) {
            return;
        }
        self.modal = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn save_new_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else { return };
        if self.busy.is_some() {
            return;
        }
        let name = modal.input.read(cx).text().trim().to_string();
        if name.is_empty() {
            modal.error = Some("Give it a name so everyone knows whose it is.".into());
            cx.notify();
            return;
        }
        let hue = modal.hue;
        let focus = self.focus.clone();
        self.run(
            Busy::Capturing,
            cx,
            ops::capture,
            move |this, result, cx| match result {
                Ok(c) => {
                    let t = store::now();
                    let profile = Profile {
                        id: store::new_id(),
                        name: name.clone(),
                        hue,
                        created: t,
                        updated: t,
                        settings: c.settings,
                        graphics_ini: c.graphics_ini,
                        captured_from: Some(c.account.clone()),
                    };
                    if let Err(e) = store::save_profile(&profile) {
                        this.toast(ToastKind::Error, "Couldn't save the profile", Some(e.to_string()), cx);
                        return;
                    }
                    this.state.wearing.insert(c.puuid, profile.id.clone());
                    this.save_state();
                    this.cards.push(Card::new(profile));
                    this.modal = None;
                    this.toast(
                        ToastKind::Success,
                        format!("Saved “{name}”"),
                        Some("Next time, click Switch before launching VALORANT.".into()),
                        cx,
                    );
                }
                Err(e) => {
                    if let Some(m) = this.modal.as_mut() {
                        m.error = Some(e.to_string().into());
                    }
                }
            },
        );
        window.focus(&focus);
    }

    fn overwrite(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm = None;
        if self.explain_blocker(cx) {
            return;
        }
        self.run(
            Busy::Updating(id.clone()),
            cx,
            ops::capture,
            move |this, result, cx| match result {
                Ok(c) => {
                    let Some(card) = this.cards.iter_mut().find(|k| k.profile.id == id) else {
                        return;
                    };
                    card.profile.settings = c.settings;
                    if c.graphics_ini.is_some() {
                        card.profile.graphics_ini = c.graphics_ini;
                    }
                    card.profile.updated = store::now();
                    card.profile.captured_from = Some(c.account);
                    card.preview = preview::summarize(&card.profile.settings);
                    let name = card.profile.name.clone();
                    let saved = store::save_profile(&card.profile);
                    this.state.wearing.insert(c.puuid, id);
                    this.save_state();
                    match saved {
                        Ok(()) => this.toast(ToastKind::Success, format!("Updated “{name}”"), Some("Saved what's on this account right now.".into()), cx),
                        Err(e) => this.toast(ToastKind::Error, "Couldn't save the profile", Some(e.to_string()), cx),
                    }
                }
                Err(e) => this.toast(ToastKind::Error, "Couldn't read this account's settings", Some(e.to_string()), cx),
            },
        );
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm = None;
        let name = self.card(&id).map(|c| c.profile.name.clone()).unwrap_or_default();
        match store::delete_profile(&id) {
            Ok(()) => {
                self.cards.retain(|c| c.profile.id != id);
                self.state.wearing.retain(|_, v| *v != id);
                self.save_state();
                self.toast(ToastKind::Info, format!("Deleted “{name}”"), None, cx);
            }
            Err(e) => self.toast(ToastKind::Error, "Couldn't delete it", Some(e.to_string()), cx),
        }
    }

    fn share(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(card) = self.card(&id) else { return };
        let name = card.profile.name.clone();
        match store::share_code(&card.profile) {
            Ok(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code));
                self.toast(
                    ToastKind::Success,
                    format!("Share code for “{name}” copied"),
                    Some("Paste it to a friend. They copy it and press Import.".into()),
                    cx,
                );
            }
            Err(e) => self.toast(ToastKind::Error, "Couldn't make a share code", Some(e.to_string()), cx),
        }
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let text = cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .unwrap_or_default();
        match store::parse_share_code(&text) {
            Ok(mut profile) => {
                let base = profile.name.clone();
                let mut n = 2;
                while self.cards.iter().any(|c| c.profile.name == profile.name) {
                    profile.name = format!("{base} ({n})");
                    n += 1;
                }
                if let Err(e) = store::save_profile(&profile) {
                    self.toast(ToastKind::Error, "Couldn't save the profile", Some(e.to_string()), cx);
                    return;
                }
                let name = profile.name.clone();
                self.cards.push(Card::new(profile));
                self.toast(
                    ToastKind::Success,
                    format!("Imported “{name}”"),
                    Some("Hit Switch on it to put it on this account.".into()),
                    cx,
                );
            }
            Err(e) => self.toast(
                ToastKind::Info,
                "Nothing to import",
                Some(format!("{e} Copy a code first, then press Import.")),
                cx,
            ),
        }
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.explain_blocker(cx) {
            return;
        }
        self.run(Busy::Undoing, cx, ops::undo, |this, result, cx| match result {
            Ok(r) => {
                match r.was_wearing {
                    Some(prev) => this.state.wearing.insert(r.puuid, prev),
                    None => this.state.wearing.remove(&r.puuid),
                };
                this.save_state();
                this.refresh_backup_flag();
                this.toast(
                    ToastKind::Success,
                    format!("Restored {}'s previous settings", r.account),
                    None,
                    cx,
                );
            }
            Err(e) => this.toast(ToastKind::Error, "Couldn't undo", Some(e.to_string()), cx),
        });
    }

    fn toggle_graphics(&mut self, cx: &mut Context<Self>) {
        self.state.include_graphics = !self.state.include_graphics;
        self.save_state();
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() || ev.keystroke.modifiers.modified() {
            return;
        }
        if let Ok(n @ 1..=9) = ev.keystroke.key.parse::<usize>()
            && let Some(card) = self.cards.get(n - 1)
        {
            let id = card.profile.id.clone();
            self.apply(id, cx);
        }
    }
}

fn puuid_of(conn: &Conn) -> Option<String> {
    match conn {
        Conn::Ready(id) => Some(id.puuid.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Small building blocks

fn icon(name: &str, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .font_family("Segoe UI")
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(theme::surface_hi())
            .border_1()
            .border_color(theme::border_hi())
            .text_size(px(12.))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    move |_, cx| cx.new(|_| Tip(text.into())).into()
}

fn button_base(id: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .h(px(36.))
        .px(px(14.))
        .rounded(px(10.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
}

fn primary_button(id: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    button_base(id)
        .text_color(gpui::white())
        .bg(linear_gradient(
            180.,
            linear_color_stop(theme::accent_hi(), 0.),
            linear_color_stop(theme::accent(), 1.),
        ))
        .shadow(vec![BoxShadow {
            color: theme::alpha(theme::accent(), 0.35),
            offset: point(px(0.), px(4.)),
            blur_radius: px(14.),
            spread_radius: px(-4.),
        }])
        .when(!enabled, |b| b.opacity(0.45))
        .when(enabled, |b| b.hover(|s| s.opacity(0.92)))
}

fn ghost_button(id: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id)
        .text_color(theme::text())
        .bg(theme::surface_hi())
        .border_1()
        .border_color(theme::border())
        .hover(|s| s.bg(theme::border()).border_color(theme::border_hi()))
}

fn icon_button(id: impl Into<SharedString>, name: &str, tooltip: &'static str) -> Stateful<Div> {
    div()
        .id(id.into())
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::border()))
        .tooltip(tip(tooltip))
        .child(icon(name, 15., theme::muted()))
}

fn chip(label: &str, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(theme::field())
        .border_1()
        .border_color(theme::border())
        .text_size(px(12.))
        .child(div().text_color(theme::faint()).child(label.to_string()))
        .child(div().text_color(theme::text()).child(value))
}

fn crosshair_glyph(rgb: Option<(u8, u8, u8)>) -> Div {
    let color: Hsla = rgb
        .map(|(r, g, b)| {
            Rgba {
                r: r as f32 / 255.,
                g: g as f32 / 255.,
                b: b as f32 / 255.,
                a: 1.,
            }
            .into()
        })
        .unwrap_or_else(theme::green);
    let arm = |l: f32, t: f32, w: f32, h: f32| {
        div()
            .absolute()
            .left(px(l))
            .top(px(t))
            .w(px(w))
            .h(px(h))
            .bg(color)
    };
    div()
        .relative()
        .flex_none()
        .size(px(22.))
        .rounded(px(5.))
        .bg(gpui::black())
        .child(arm(3., 10., 5., 2.))
        .child(arm(14., 10., 5., 2.))
        .child(arm(10., 3., 2., 5.))
        .child(arm(10., 14., 2., 5.))
        .child(arm(10., 10., 2., 2.))
}

fn avatar(name: &str, hue: f32, size: f32) -> Div {
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(linear_gradient(
            135.,
            linear_color_stop(theme::avatar(hue), 0.),
            linear_color_stop(theme::avatar_deep(hue), 1.),
        ))
        .text_color(gpui::white())
        .text_size(px(size * 0.42))
        .font_weight(FontWeight::BOLD)
        .child(initial)
}

fn ago(ts: i64) -> String {
    let s = (store::now() - ts).max(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

fn fmt_sens(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.contains('.') { s.to_string() } else { format!("{s}.0") }
}

// ---------------------------------------------------------------------------
// Rendering

impl Loadout {
    fn render_titlebar(&self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let control = |id: &'static str, name: &'static str, area: WindowControlArea, danger: bool| {
            div()
                .id(id)
                .h_full()
                .w(px(46.))
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    if danger {
                        s.bg(theme::red())
                    } else {
                        s.bg(theme::surface_hi())
                    }
                })
                .child(icon(name, 14., theme::muted()))
        };
        div()
            .id("titlebar")
            .flex()
            .flex_none()
            .items_center()
            .h(px(40.))
            .w_full()
            .child(
                div()
                    .id("drag")
                    .flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .gap(px(10.))
                    .pl(px(18.))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .size(px(22.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(linear_gradient(
                                135.,
                                linear_color_stop(theme::accent_hi(), 0.),
                                linear_color_stop(theme::avatar_deep(0.95), 1.),
                            ))
                            .child(icon("layers", 13., gpui::white())),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Loadout"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::faint())
                            .child("settings switcher"),
                    ),
            )
            .child(control("min", "minus", WindowControlArea::Min, false))
            .child(control("close", "x", WindowControlArea::Close, true))
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, eyebrow, title, subtitle): (Hsla, &str, String, AnyElement) = match &self.conn
        {
            Conn::Searching => (
                theme::faint(),
                "RIOT CLIENT",
                "Looking for the Riot Client…".into(),
                muted_line("This only takes a moment.").into_any_element(),
            ),
            Conn::NoClient => (
                theme::faint(),
                "RIOT CLIENT",
                "Riot Client isn't open".into(),
                muted_line("Open it and sign in. Loadout picks it up automatically.")
                    .into_any_element(),
            ),
            Conn::SignedOut => (
                theme::amber(),
                "RIOT CLIENT",
                "Waiting for someone to sign in".into(),
                muted_line("Sign in to the shared account in the Riot Client.").into_any_element(),
            ),
            Conn::Ready(id) => {
                let wearing = self.wearing().and_then(|w| self.card(w));
                let sub = match wearing {
                    Some(card) => div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .text_color(theme::muted())
                        .child("Wearing")
                        .child(avatar(&card.profile.name, card.profile.hue, 18.))
                        .child(
                            div()
                                .text_color(theme::text())
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!("{}'s settings", card.profile.name)),
                        )
                        .into_any_element(),
                    None => muted_line(if self.cards.is_empty() {
                        "Save the settings on this account to make your first profile."
                    } else {
                        "The settings on this account aren't one of your profiles."
                    })
                    .into_any_element(),
                };
                (theme::green(), "SIGNED IN", id.display(), sub)
            }
        };

        div()
            .mx(px(24.))
            .p(px(18.))
            .rounded(px(16.))
            .bg(linear_gradient(
                160.,
                linear_color_stop(theme::surface_hi(), 0.),
                linear_color_stop(theme::surface(), 1.),
            ))
            .border_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .size(px(48.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::alpha(color, 0.12))
                    .border_1()
                    .border_color(theme::alpha(color, 0.25))
                    .child(icon("user", 20., color)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(div().size(px(6.)).rounded_full().bg(color))
                            .child(eyebrow.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .truncate()
                            .child(title),
                    )
                    .child(subtitle),
            )
            .when(self.has_backup && matches!(self.conn, Conn::Ready(_)), |d| {
                let undoing = self.busy == Some(Busy::Undoing);
                d.child(
                    ghost_button("undo")
                        .child(icon("undo", 14., theme::muted()))
                        .child(if undoing { "Restoring…" } else { "Undo last switch" })
                        .tooltip(tip("Put back whatever was on this account before your last switch"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.undo(cx))),
                )
            })
    }

    fn render_game_banner(&self) -> impl IntoElement {
        div()
            .mx(px(24.))
            .mt(px(12.))
            .px(px(16.))
            .py(px(12.))
            .rounded(px(12.))
            .bg(theme::alpha(theme::amber(), 0.08))
            .border_1()
            .border_color(theme::alpha(theme::amber(), 0.25))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(icon("alert", 16., theme::amber()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::amber())
                            .child("VALORANT is running"),
                    )
                    .child(muted_line(
                        "Switching is paused until you close the game. Your match isn't touched.",
                    )),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.state.include_graphics;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .px(px(24.))
            .pt(px(22.))
            .pb(px(14.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Profiles"),
            )
            .child(
                div()
                    .px(px(7.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(theme::surface_hi())
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child(self.cards.len().to_string()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("graphics-toggle")
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(36.))
                    .px(px(12.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::surface()))
                    .tooltip(tip("Graphics are stored on this PC, not in the cloud. When on, Loadout copies them too."))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_graphics(cx)))
                    .child(icon("monitor", 14., theme::muted()))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::muted())
                            .child("Include graphics"),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .h(px(20.))
                            .p(px(3.))
                            .rounded_full()
                            .flex()
                            .when(on, |d| d.justify_end())
                            .bg(if on { theme::accent() } else { theme::border() })
                            .child(div().size(px(14.)).rounded_full().bg(gpui::white())),
                    ),
            )
            .child(
                ghost_button("import")
                    .child(icon("import", 14., theme::muted()))
                    .child("Import code")
                    .tooltip(tip("Add a profile from a share code on your clipboard"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.import(cx))),
            )
    }

    fn render_card(&self, ix: usize, card: &Card, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &card.profile;
        let id = p.id.clone();
        let wearing = self.wearing() == Some(&p.id);
        let applying = self.busy == Some(Busy::Applying(p.id.clone()));
        let updating = self.busy == Some(Busy::Updating(p.id.clone()));
        let ready = self.blocker().is_none();
        let group: SharedString = format!("card-{}", p.id).into();
        let tint = theme::avatar(p.hue);

        let mut stats = div().flex().flex_wrap().gap(px(6.));
        if let Some(s) = card.preview.sensitivity {
            stats = stats.child(chip("Sens", fmt_sens(s)));
        }
        if let Some(s) = card.preview.scoped {
            stats = stats.child(chip("Scoped", fmt_sens(s)));
        }
        stats = stats.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .pl(px(3.))
                .pr(px(10.))
                .rounded(px(8.))
                .bg(theme::field())
                .border_1()
                .border_color(theme::border())
                .text_size(px(12.))
                .text_color(theme::text())
                .child(crosshair_glyph(card.preview.crosshair_rgb))
                .child(
                    card.preview
                        .crosshair_name
                        .clone()
                        .unwrap_or_else(|| "Crosshair".into()),
                ),
        );
        if p.graphics_ini.is_some() {
            stats = stats.child(
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .bg(theme::field())
                    .border_1()
                    .border_color(theme::border())
                    .child(icon("monitor", 13., theme::faint())),
            );
        }

        let action = {
            let id = id.clone();
            let button = if wearing && !applying {
                ghost_button(SharedString::from(format!("apply-{}", p.id)))
                    .w_full()
                    .h(px(40.))
                    .text_color(theme::green())
                    .child(icon("check", 15., theme::green()))
                    .child("On this account")
                    .tooltip(tip("Already applied. Click to apply again."))
            } else {
                primary_button(SharedString::from(format!("apply-{}", p.id)), ready)
                    .w_full()
                    .h(px(40.))
                    .child(if applying {
                        format!("Switching to {}…", p.name)
                    } else {
                        format!("Switch to {}", p.name)
                    })
                    .when(!applying, |b| b.child(icon("arrow-right", 15., gpui::white())))
            };
            button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.apply(id.clone(), cx)
            }))
        };

        let confirm = self
            .confirm
            .as_ref()
            .filter(|(cid, _)| *cid == p.id)
            .map(|(_, kind)| *kind);

        div()
            .id(SharedString::from(format!("card-{}", p.id)))
            .group(group.clone())
            .relative()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(18.))
            .rounded(px(16.))
            .bg(theme::surface())
            .border_1()
            .border_color(if wearing {
                theme::alpha(tint, 0.45)
            } else {
                theme::border()
            })
            .when(wearing, |d| {
                d.shadow(vec![BoxShadow {
                    color: theme::alpha(tint, 0.18),
                    offset: point(px(0.), px(8.)),
                    blur_radius: px(28.),
                    spread_radius: px(-8.),
                }])
            })
            .hover(|s| s.border_color(theme::border_hi()).bg(theme::surface_hi()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(avatar(&p.name, p.hue, 44.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .truncate()
                                    .child(p.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::faint())
                                    .child(if updating {
                                        "Updating…".to_string()
                                    } else {
                                        format!("Saved {}", ago(p.updated))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(2.))
                            .opacity(0.)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .child(
                                icon_button(format!("share-{}", p.id), "share", "Copy share code")
                                    .on_click(cx.listener({
                                        let id = id.clone();
                                        move |this, _: &ClickEvent, _, cx| this.share(id.clone(), cx)
                                    })),
                            )
                            .child(
                                icon_button(
                                    format!("update-{}", p.id),
                                    "refresh",
                                    "Replace with this account's current settings",
                                )
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.confirm = Some((id.clone(), ConfirmKind::Overwrite));
                                        cx.notify();
                                    }
                                })),
                            )
                            .child(
                                icon_button(format!("delete-{}", p.id), "trash", "Delete profile")
                                    .on_click(cx.listener({
                                        let id = id.clone();
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.confirm = Some((id.clone(), ConfirmKind::Delete));
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            )
            .child(stats)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().child(action))
                    .when(ix < 9, |d| {
                        d.child(
                            div()
                                .size(px(28.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .border_1()
                                .border_color(theme::border())
                                .text_size(px(12.))
                                .text_color(theme::faint())
                                .child((ix + 1).to_string()),
                        )
                    }),
            )
            .when_some(confirm, |d, kind| {
                d.child(self.render_confirm(kind, p, cx))
            })
            .when(applying, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(18.))
                        .right(px(18.))
                        .bottom(px(10.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(theme::accent())
                        .with_animation(
                            "applying",
                            Animation::new(Duration::from_millis(900))
                                .repeat()
                                .with_easing(pulsating_between(0.2, 1.0)),
                            |el, delta| el.opacity(delta),
                        ),
                )
            })
    }

    fn render_confirm(&self, kind: ConfirmKind, p: &Profile, cx: &mut Context<Self>) -> impl IntoElement {
        let id = p.id.clone();
        let (title, body, cta) = match kind {
            ConfirmKind::Delete => (
                format!("Delete “{}”?", p.name),
                "Only the saved profile is removed. No account is changed.",
                "Delete",
            ),
            ConfirmKind::Overwrite => (
                format!("Replace “{}”?", p.name),
                "Saves whatever is on the signed-in account right now into this profile. Use it after changing settings in-game.",
                "Replace",
            ),
        };
        div()
            .id(SharedString::from(format!("confirm-{}", p.id)))
            .absolute()
            .inset_0()
            .rounded(px(16.))
            .bg(theme::alpha(theme::surface_hi(), 0.97))
            .border_1()
            .border_color(theme::border_hi())
            .occlude()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(8.))
            .p(px(20.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(muted_line(body))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .mt(px(8.))
                    .child(
                        ghost_button("confirm-cancel")
                            .flex_1()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        primary_button("confirm-go", true)
                            .flex_1()
                            .child(cta)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| match kind {
                                ConfirmKind::Delete => this.delete(id.clone(), cx),
                                ConfirmKind::Overwrite => this.overwrite(id.clone(), cx),
                            })),
                    ),
            )
    }

    fn render_add_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("add-card")
            .group("add-card")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .min_h(px(200.))
            .p(px(18.))
            .rounded(px(16.))
            .border_1()
            .border_dashed()
            .border_color(theme::border_hi())
            .cursor_pointer()
            .hover(|s| s.bg(theme::surface()).border_color(theme::alpha(theme::accent(), 0.6)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_new_profile(window, cx)))
            .child(
                div()
                    .size(px(44.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::surface_hi())
                    .border_1()
                    .border_color(theme::border())
                    .group_hover("add-card", |s| s.bg(theme::alpha(theme::accent(), 0.15)))
                    .child(icon("plus", 20., theme::accent())),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Save current settings"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::faint())
                    .text_center()
                    .child("Snapshot what's on this account as a new profile"),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = |n: &'static str, title: &'static str, body: &'static str| {
            div()
                .flex()
                .gap(px(14.))
                .items_start()
                .child(
                    div()
                        .size(px(26.))
                        .flex_none()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme::alpha(theme::accent(), 0.14))
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::accent())
                        .child(n.to_string()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .child(title.to_string()),
                        )
                        .child(muted_line(body)),
                )
        };
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap(px(22.))
                    .p(px(28.))
                    .rounded(px(20.))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child("One account, everyone's settings"),
                            )
                            .child(muted_line(
                                "Each friend saves their settings once. After that, switching is one click.",
                            )),
                    )
                    .child(step(
                        "1",
                        "Sign in with your settings on",
                        "Use the Riot Client on the account that has your sens, binds and crosshair.",
                    ))
                    .child(step(
                        "2",
                        "Save them as your profile",
                        "Give it your name. Loadout keeps a copy on this PC.",
                    ))
                    .child(step(
                        "3",
                        "Switch before you play",
                        "Click your card (or press its number), then launch VALORANT.",
                    ))
                    .child(
                        primary_button("empty-save", self.blocker().is_none())
                            .h(px(44.))
                            .child(icon("plus", 16., gpui::white()))
                            .child("Save current settings")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_new_profile(window, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .text_size(px(12.))
                            .text_color(theme::faint())
                            .child("Got a share code from a friend? Copy it and press Import code."),
                    ),
            )
    }

    fn render_grid(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let cols = if width >= px(1180.) {
            4
        } else if width >= px(880.) {
            3
        } else {
            2
        };
        div()
            .id("grid-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(24.))
            .pb(px(24.))
            .child(
                div()
                    .grid()
                    .grid_cols(cols)
                    .gap(px(14.))
                    .children(
                        self.cards
                            .iter()
                            .enumerate()
                            .map(|(ix, c)| self.render_card(ix, c, cx).into_any_element()),
                    )
                    .child(self.render_add_card(cx)),
            )
    }

    fn render_modal(&self, modal: &NewProfile, cx: &mut Context<Self>) -> impl IntoElement {
        let name = modal.input.read(cx).text();
        let capturing = self.busy == Some(Busy::Capturing);
        let what = if self.state.include_graphics {
            "sensitivity, keybinds, crosshairs, HUD and graphics"
        } else {
            "sensitivity, keybinds, crosshairs and HUD"
        };
        div()
            .id("modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::alpha(gpui::black(), 0.6))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_modal(window, cx)))
            .child(
                div()
                    .id("modal")
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .p(px(24.))
                    .rounded(px(20.))
                    .bg(theme::surface_hi())
                    .border_1()
                    .border_color(theme::border_hi())
                    .shadow(vec![BoxShadow {
                        color: theme::alpha(gpui::black(), 0.5),
                        offset: point(px(0.), px(20.)),
                        blur_radius: px(60.),
                        spread_radius: px(-10.),
                    }])
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.))
                            .child(avatar(if name.is_empty() { "?" } else { &name }, modal.hue, 52.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child("Save as a new profile"),
                                    )
                                    .child(muted_line(format!(
                                        "Copies the {what} on {}.",
                                        self.account_label()
                                    ))),
                            ),
                    )
                    .child(field_label("Whose settings are these?"))
                    .child(modal.input.clone())
                    .child(field_label("Color"))
                    .child(div().flex().gap(px(8.)).children(theme::HUES.iter().map(|&h| {
                        let selected = (h - modal.hue).abs() < 0.001;
                        div()
                            .id(SharedString::from(format!("hue-{h}")))
                            .size(px(30.))
                            .rounded_full()
                            .p(px(3.))
                            .border_2()
                            .border_color(if selected {
                                theme::text()
                            } else {
                                gpui::transparent_black()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(m) = this.modal.as_mut() {
                                    m.hue = h;
                                }
                                cx.notify();
                            }))
                            .child(div().size_full().rounded_full().bg(theme::avatar(h)))
                    })))
                    .when_some(modal.error.clone(), |d, err| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .text_color(theme::red())
                                .child(icon("alert", 14., theme::red()))
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .mt(px(4.))
                            .child(
                                ghost_button("modal-cancel")
                                    .flex_1()
                                    .h(px(42.))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.close_modal(window, cx)
                                    })),
                            )
                            .child(
                                primary_button("modal-save", !capturing)
                                    .flex_1()
                                    .h(px(42.))
                                    .child(if capturing { "Saving…" } else { "Save profile" })
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.save_new_profile(window, cx)
                                    })),
                            ),
                    ),
            )
            .with_animation(
                "modal-in",
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            )
    }

    fn render_toast(&self, toast: &Toast) -> impl IntoElement {
        let (color, name) = match toast.kind {
            ToastKind::Success => (theme::green(), "check"),
            ToastKind::Error => (theme::red(), "alert"),
            ToastKind::Info => (theme::amber(), "alert"),
        };
        div()
            .absolute()
            .bottom(px(52.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .max_w(px(560.))
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .pl(px(14.))
                    .pr(px(18.))
                    .py(px(12.))
                    .rounded(px(14.))
                    .bg(theme::surface_hi())
                    .border_1()
                    .border_color(theme::alpha(color, 0.35))
                    .shadow(vec![BoxShadow {
                        color: theme::alpha(gpui::black(), 0.45),
                        offset: point(px(0.), px(12.)),
                        blur_radius: px(36.),
                        spread_radius: px(-8.),
                    }])
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme::alpha(color, 0.15))
                            .child(icon(name, 13., color)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(toast.title.clone()),
                            )
                            .when_some(toast.body.clone(), |d, b| d.child(muted_line(b))),
                    )
                    .with_animation(
                        SharedString::from(format!("toast-{}", toast.id)),
                        Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
                        |el, t| el.opacity(t).mt(px(10. * (1. - t))),
                    ),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(38.))
            .px(px(24.))
            .border_t_1()
            .border_color(theme::border())
            .text_size(px(12.))
            .text_color(theme::faint())
            .child("Press 1–9 to switch · Switch before launching VALORANT · Every switch is backed up")
            .child(div().flex_1())
            .child(
                div()
                    .id("open-backups")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme::muted()))
                    .on_click(cx.listener(|_, _: &ClickEvent, _, _| {
                        let dir = store::backups_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let _ = std::process::Command::new("explorer").arg(dir).spawn();
                    }))
                    .child(icon("folder", 12., theme::faint()))
                    .child("Backups"),
            )
    }
}

fn muted_line(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(theme::muted())
        .child(text.into())
}

fn field_label(text: &'static str) -> Div {
    div()
        .mb(px(-8.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::muted())
        .child(text)
}

impl Focusable for Loadout {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Loadout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("root")
            .key_context("Loadout")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if this.modal.is_some() {
                    this.save_new_profile(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.modal.is_some() {
                    this.close_modal(window, cx);
                } else if this.confirm.take().is_some() {
                    cx.notify();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family("Segoe UI")
            .bg(theme::bg())
            .text_color(theme::text())
            .child(self.render_titlebar(window, cx))
            .child(self.render_account(cx))
            .when(self.valorant_running, |d| d.child(self.render_game_banner()))
            .map(|d| {
                if self.cards.is_empty() {
                    d.child(self.render_empty(cx))
                } else {
                    d.child(self.render_toolbar(cx)).child(self.render_grid(window, cx))
                }
            })
            .child(self.render_footer(cx))
            .when_some(self.modal.as_ref(), |d, m| d.child(self.render_modal(m, cx)))
            .when_some(self.toast.as_ref(), |d, t| d.child(self.render_toast(t)))
    }
}
