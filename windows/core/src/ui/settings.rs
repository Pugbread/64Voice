//! The settings window: what is on each page, where, and what it looks like.
//!
//! On Windows every interactive item is a real button, check box, list or text field, so keyboard and screen
//! readers work as everywhere else; only the painting comes from here. That also allows looking at the whole
//! window on a machine without Windows.

use super::canvas::{Canvas, Color, Shape};
use super::text::Fonts;
use super::theme::Theme;
use crate::dictionary::Entry;
use crate::geometry::{Point, Rect, point, rect};
use crate::hotkey::Hotkey;
use crate::models::Model;
use crate::settings::{Mode, Settings};

pub const WIDTH: f64 = 720.0;
pub const HEIGHT: f64 = 548.0;
const SIDEBAR: f64 = 188.0;
const LEFT: f64 = SIDEBAR + 24.0;
const CONTENT: f64 = WIDTH - LEFT - 24.0;
const TOP: f64 = 64.0;

pub const ENTRY_ROW: f64 = 44.0;
pub const MICROPHONE_ROW: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum Page {
    #[default]
    General,
    Dictionary,
    Microphone,
    Model,
    Notch,
}

impl Page {
    pub const ALL: [Self; 5] = [Self::General, Self::Dictionary, Self::Microphone, Self::Model, Self::Notch];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Dictionary => "Dictionary",
            Self::Microphone => "Microphone",
            Self::Model => "Speech model",
            Self::Notch => "Notch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Page(Page),
    Hotkey,
    Mode(ModeIndex),
    Sounds,
    RestoreClipboard,
    StartWithWindows,
    EntryText,
    EntryAliases,
    EntrySave,
    EntryCancel,
    EntryList,
    EntryEdit,
    EntryToggle,
    EntryRemove,
    DictionaryFile,
    MicrophoneList,
    MicrophoneAccess,
    Model(ModelIndex),
    ModelRetry,
    SmartPlacement,
    FollowCursor,
    LiveTranscript,
}

/// Index into `Mode::ALL`.
pub type ModeIndex = u8;
/// Index into `Model::ALL`.
pub type ModelIndex = u8;

/// State of the speech model's files.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelState {
    Preparing,
    Downloading { done: u64, total: u64, speed: f64, is_retrying: bool },
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub id: String,
    pub name: String,
}

/// Everything the window shows.
#[derive(Clone, Debug)]
pub struct View {
    pub page: Page,
    pub settings: Settings,
    pub start_with_windows: bool,
    pub model: ModelState,
    pub inputs: Vec<Input>,
    pub default_input: Option<String>,
    pub is_microphone_blocked: bool,
    pub entries: Vec<Entry>,
    pub selected_entry: Option<usize>,
    /// The entry in the text fields is being changed, not added.
    pub is_editing: bool,
    /// Something to say about the dictionary: an unreadable file, a duplicate word.
    pub dictionary_message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Good,
    Warning,
    Bad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Semibold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Painted by the window itself.
    Card,
    Line,
    Text { text: String, size: f64, weight: Weight, tone: Tone, is_secondary: bool },
    Progress(f64),
    /// Real controls.
    Nav { title: &'static str, is_on: bool },
    Toggle { title: &'static str, detail: &'static str, is_on: bool },
    Radio { title: String, detail: String, is_on: bool },
    Button { title: String, is_primary: bool, has_menu: bool, is_enabled: bool },
    Field { hint: &'static str, name: &'static str },
    List { row_height: f64, name: &'static str },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Set for everything the user can interact with.
    pub id: Option<Id>,
    pub rect: Rect,
    pub kind: Kind,
}

/// How an item is being used right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    pub is_hovered: bool,
    pub is_pressed: bool,
    pub has_focus: bool,
}

/// One row of a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub title: String,
    pub detail: String,
    pub is_dimmed: bool,
    pub is_checked: bool,
}

impl View {
    pub fn entry_rows(&self) -> Vec<Row> {
        self.entries
            .iter()
            .map(|e| Row {
                title: e.text.clone(),
                detail: match (e.enabled, e.aliases.is_empty()) {
                    (false, _) => "Off".into(),
                    (true, true) => String::new(),
                    (true, false) => format!("also “{}”", e.aliases.join("”, “")),
                },
                is_dimmed: !e.enabled,
                is_checked: false,
            })
            .collect()
    }

    /// The first row stands for the Windows default.
    pub fn microphone_rows(&self) -> Vec<Row> {
        let chosen = self.settings.microphone.as_ref();
        let default = self.default_input.clone().unwrap_or_else(|| "none found".into());
        let mut rows = vec![Row {
            title: "Windows default".into(),
            detail: default,
            is_dimmed: false,
            is_checked: chosen.is_none(),
        }];
        rows.extend(self.inputs.iter().map(|i| Row {
            title: i.name.clone(),
            detail: String::new(),
            is_dimmed: false,
            is_checked: chosen.is_some_and(|c| c.id == i.id),
        }));
        if let Some(missing) = chosen.filter(|c| self.inputs.iter().all(|i| i.id != c.id)) {
            rows.push(Row {
                title: missing.name.clone(),
                detail: "not connected".into(),
                is_dimmed: true,
                is_checked: true,
            });
        }
        rows
    }

    pub fn items(&self) -> Vec<Item> {
        let mut b = Builder { items: Vec::new(), y: TOP };
        for (i, page) in Page::ALL.into_iter().enumerate() {
            let r = rect(12.0, 20.0 + i as f64 * 38.0, SIDEBAR - 24.0, 34.0);
            b.push(Some(Id::Page(page)), r, Kind::Nav { title: page.title(), is_on: self.page == page });
        }
        b.text(rect(24.0, HEIGHT - 70.0, SIDEBAR - 36.0, 54.0), &self.hint(), 12.0, Weight::Regular, true, Tone::Plain);
        let title = rect(LEFT, 20.0, CONTENT, 30.0);
        b.text(title, self.page.title(), 20.0, Weight::Semibold, false, Tone::Plain);
        match self.page {
            Page::General => self.general(&mut b),
            Page::Dictionary => self.dictionary(&mut b),
            Page::Microphone => self.microphone(&mut b),
            Page::Model => self.model(&mut b),
            Page::Notch => self.notch(&mut b),
        }
        b.items
    }

    /// How to dictate, in the corner of the sidebar.
    fn hint(&self) -> String {
        let key = self.settings.hotkey.short_title();
        match self.settings.mode {
            Mode::Hybrid => format!("Hold {key} and speak, or tap it to start and stop."),
            Mode::Hold => format!("Hold {key} and speak."),
            Mode::Toggle => format!("Tap {key} to start and stop."),
        }
    }

    fn general(&self, b: &mut Builder) {
        let key = b.card(52.0);
        b.text(key.inset(16.0, 16.0), "Dictation key", 14.0, Weight::Regular, false, Tone::Plain);
        let button = Kind::Button {
            title: self.settings.hotkey.title().into(),
            is_primary: false,
            has_menu: true,
            is_enabled: true,
        };
        b.push(Some(Id::Hotkey), rect(key.right() - 196.0, key.y + 10.0, 184.0, 32.0), button);
        b.note(match self.settings.hotkey {
            Hotkey::RightAlt => "Typing with it still works: AltGr characters and shortcuts don't start a dictation.",
            Hotkey::RightCtrl => "Shortcuts with it still work and don't start a dictation.",
            _ => "While 64Voice is running, this key only starts dictations.",
        });

        let modes = b.card(3.0 * 50.0);
        for (i, mode) in Mode::ALL.into_iter().enumerate() {
            let kind =
                Kind::Radio { title: mode.title().into(), detail: mode.detail().into(), is_on: self.settings.mode == mode };
            b.row(&modes, i, 50.0, Id::Mode(i as u8), kind);
        }
        b.note("Press Esc to cancel a dictation.");

        let toggles = [
            (Id::Sounds, "Play sounds", "A soft tick when recording starts and stops.", self.settings.sounds),
            (
                Id::RestoreClipboard,
                "Restore clipboard",
                "Text is pasted through the clipboard; what was on it comes back.",
                self.settings.restore_clipboard,
            ),
            (Id::StartWithWindows, "Start with Windows", "Waits in the notification area.", self.start_with_windows),
        ];
        b.toggles(&toggles);
    }

    fn dictionary(&self, b: &mut Builder) {
        let intro = "Names and terms 64Voice should know. If one still comes out wrong, add what it was heard as.";
        b.text(rect(LEFT, 50.0, CONTENT, 34.0), intro, 12.0, Weight::Regular, true, Tone::Plain);
        let y = 92.0;
        let field = |id, name, hint, x: f64, w: f64| Item {
            id: Some(id),
            rect: rect(LEFT + x, y, w, 32.0),
            kind: Kind::Field { hint, name },
        };
        let save_width = 76.0;
        let fields = CONTENT - save_width - 16.0;
        let first = (fields * 0.42).round();
        b.items.push(field(Id::EntryText, "Word or phrase", "Word or phrase", 0.0, first));
        let second = field(Id::EntryAliases, "Often heard as, separated by commas", "Often heard as (with commas)", first + 8.0, fields - first);
        b.items.push(second);
        let save = if self.is_editing { "Save" } else { "Add" };
        b.button(Id::EntrySave, rect(LEFT + CONTENT - save_width, y, save_width, 32.0), save, true, true);

        let mut top = y + 44.0;
        if let Some(message) = &self.dictionary_message {
            b.text(rect(LEFT, top - 4.0, CONTENT, 34.0), message, 12.0, Weight::Regular, false, Tone::Bad);
            top += 34.0;
        }
        let bottom = HEIGHT - 68.0;
        let list = rect(LEFT, top, CONTENT, bottom - top);
        b.push(None, list, Kind::Card);
        let kind = Kind::List { row_height: ENTRY_ROW, name: "Words" };
        b.push(Some(Id::EntryList), list.inset(1.0, 6.0), kind);
        if self.entries.is_empty() {
            let center = rect(list.x + 60.0, list.y + list.h / 2.0 - 24.0, list.w - 120.0, 48.0);
            b.text(center, "No words yet. Add names, products or terms you say often.", 13.0, Weight::Regular, true, Tone::Plain);
        }

        let y = bottom + 14.0;
        let selected = self.selected_entry.and_then(|i| self.entries.get(i));
        let can = selected.is_some() && !self.is_editing;
        if self.is_editing {
            b.button(Id::EntryCancel, rect(LEFT, y, 84.0, 32.0), "Cancel", false, true);
        } else {
            b.button(Id::EntryEdit, rect(LEFT, y, 70.0, 32.0), "Edit", false, can);
            let toggle = if selected.is_none_or(|e| e.enabled) { "Turn off" } else { "Turn on" };
            b.button(Id::EntryToggle, rect(LEFT + 78.0, y, 84.0, 32.0), toggle, false, can);
            b.button(Id::EntryRemove, rect(LEFT + 170.0, y, 84.0, 32.0), "Remove", false, can);
        }
        b.button(Id::DictionaryFile, rect(LEFT + CONTENT - 116.0, y, 116.0, 32.0), "Show the file", false, true);
    }

    fn microphone(&self, b: &mut Builder) {
        if self.is_microphone_blocked {
            let card = b.card(72.0);
            let text = "Windows doesn't let apps use the microphone right now. Turn on microphone access for desktop apps.";
            b.text(rect(card.x + 16.0, card.y + 18.0, card.w - 176.0, 40.0), text, 12.0, Weight::Regular, false, Tone::Warning);
            b.button(Id::MicrophoneAccess, rect(card.right() - 140.0, card.y + 20.0, 128.0, 32.0), "Open Settings", true, true);
            b.y += 12.0;
        }
        let rows = self.microphone_rows().len() as f64;
        let room = HEIGHT - b.y - 76.0;
        let list = b.card((rows * MICROPHONE_ROW + 12.0).min(room));
        let kind = Kind::List { row_height: MICROPHONE_ROW, name: "Microphones" };
        b.push(Some(Id::MicrophoneList), list.inset(1.0, 6.0), kind);
        b.note("If the chosen microphone isn't connected, the Windows default is used until it is back.");
    }

    fn model(&self, b: &mut Builder) {
        let models = b.card(2.0 * 56.0);
        for (i, model) in Model::ALL.into_iter().enumerate() {
            let kind = Kind::Radio {
                title: model.title().into(),
                detail: model.detail().into(),
                is_on: self.settings.model == model,
            };
            b.row(&models, i, 56.0, Id::Model(i as u8), kind);
        }
        b.y += 14.0;

        let (text, tone) = match &self.model {
            ModelState::Preparing => ("Checking the model…".to_owned(), Tone::Plain),
            ModelState::Loading => ("Loading…".to_owned(), Tone::Plain),
            ModelState::Ready => ("Ready".to_owned(), Tone::Good),
            ModelState::Failed(message) => (message.clone(), Tone::Bad),
            ModelState::Downloading { done, total, speed, is_retrying } => {
                (download_text(*done, *total, *speed, *is_retrying), Tone::Plain)
            }
        };
        let failed = matches!(self.model, ModelState::Failed(_));
        let downloading = matches!(self.model, ModelState::Downloading { .. });
        let status = b.card(if failed { 72.0 } else if downloading { 66.0 } else { 48.0 });
        let width = if failed { status.w - 150.0 } else { status.w - 32.0 };
        let height = if failed { 42.0 } else { 20.0 };
        b.text(rect(status.x + 16.0, status.y + 15.0, width, height), &text, 13.0, Weight::Regular, false, tone);
        if failed {
            b.button(Id::ModelRetry, rect(status.right() - 112.0, status.y + 20.0, 100.0, 32.0), "Try again", true, true);
        }
        if let ModelState::Downloading { done, total, .. } = self.model {
            let bar = rect(status.x + 16.0, status.y + 44.0, status.w - 32.0, 6.0);
            b.push(None, bar, Kind::Progress(done as f64 / total.max(1) as f64));
        }
        b.note(
            "Speech is recognised on this computer. Nothing you say leaves it. The model is downloaded once from Hugging Face. \
             Parakeet TDT 0.6B by NVIDIA, licensed under CC BY 4.0.",
        );
    }

    fn notch(&self, b: &mut Builder) {
        let s = &self.settings;
        b.toggles(&[(
            Id::SmartPlacement,
            "Smart placement",
            "Moves into the emptiest space near your cursor.",
            s.smart_placement,
        )]);
        b.y -= 14.0;
        b.note("For this, 64Voice looks at the screen around the cursor while you dictate. The picture is never saved.");
        b.toggles(&[
            (Id::FollowCursor, "Follow cursor", "The notch trails your pointer while you record.", s.follow_cursor),
            (Id::LiveTranscript, "Show live transcript", "See your words in the notch as you speak.", s.live_transcript),
        ]);
    }
}

fn download_text(done: u64, total: u64, speed: f64, is_retrying: bool) -> String {
    let mb = |bytes: u64| bytes / 1_000_000;
    let mut text = format!("Downloading: {} of {} MB", mb(done), mb(total));
    if is_retrying {
        text += ", reconnecting…";
    } else if speed > 1000.0 {
        let left = (total - done.min(total)) as f64 / speed;
        text += &match left {
            l if l < 90.0 => format!(", about {} seconds left", (l / 5.0).ceil() as u64 * 5),
            l => format!(", about {} minutes left", (l / 60.0).ceil() as u64),
        };
    }
    text
}

impl Rect {
    fn inset(&self, x: f64, y: f64) -> Self {
        rect(self.x + x, self.y + y, self.w - 2.0 * x, self.h - 2.0 * y)
    }
}

struct Builder {
    items: Vec<Item>,
    y: f64,
}

impl Builder {
    fn push(&mut self, id: Option<Id>, rect: Rect, kind: Kind) {
        self.items.push(Item { id, rect, kind });
    }

    fn text(&mut self, r: Rect, text: &str, size: f64, weight: Weight, is_secondary: bool, tone: Tone) {
        self.push(None, r, Kind::Text { text: text.into(), size, weight, tone, is_secondary });
    }

    fn button(&mut self, id: Id, r: Rect, title: &str, is_primary: bool, is_enabled: bool) {
        self.push(Some(id), r, Kind::Button { title: title.into(), is_primary, has_menu: false, is_enabled });
    }

    fn card(&mut self, height: f64) -> Rect {
        let r = rect(LEFT, self.y, CONTENT, height);
        self.push(None, r, Kind::Card);
        self.y += height;
        r
    }

    /// Small print below a card.
    fn note(&mut self, text: &str) {
        let lines = if text.len() > 170 { 3.0 } else if text.len() > 84 { 2.0 } else { 1.0 };
        let r = rect(LEFT + 4.0, self.y + 7.0, CONTENT - 8.0, lines * 17.0);
        self.text(r, text, 12.0, Weight::Regular, true, Tone::Plain);
        self.y += lines * 17.0 + 20.0;
    }

    fn row(&mut self, card: &Rect, index: usize, height: f64, id: Id, kind: Kind) {
        let y = card.y + index as f64 * height;
        if index > 0 {
            self.push(None, rect(card.x + 16.0, y, card.w - 32.0, 1.0), Kind::Line);
        }
        self.push(Some(id), rect(card.x + 4.0, y + 3.0, card.w - 8.0, height - 6.0), kind);
    }

    fn toggles(&mut self, rows: &[(Id, &'static str, &'static str, bool)]) {
        let card = self.card(rows.len() as f64 * 54.0);
        for (i, &(id, title, detail, is_on)) in rows.iter().enumerate() {
            self.row(&card, i, 54.0, id, Kind::Toggle { title, detail, is_on });
        }
        self.y += 14.0;
    }
}

/// Text to draw after the shapes, by whatever draws text best on the system.
#[derive(Clone, Debug)]
pub struct TextRun {
    pub text: String,
    /// Relative to the window.
    pub rect: Rect,
    pub size: f64,
    pub weight: Weight,
    pub color: Color,
    pub align: Align,
    /// Wrap at the right edge and start at the top. Otherwise one line, centred vertically, cut with "…".
    pub is_wrapped: bool,
}

/// The colour behind an item.
pub fn surface(item: &Item, theme: &Theme) -> Color {
    match (&item.kind, item.id) {
        (Kind::Nav { .. }, _) => theme.sidebar,
        (Kind::Toggle { .. } | Kind::Radio { .. } | Kind::List { .. } | Kind::Progress(_), _) => theme.card,
        (_, Some(Id::Hotkey | Id::ModelRetry | Id::MicrophoneAccess)) => theme.card,
        _ => theme.window,
    }
}

/// Paints the window behind all items.
pub fn paint_background(canvas: &mut Canvas, theme: &Theme) {
    let all = |x: f64, w: f64| Shape::Rounded(rect(x, -1.0, w, HEIGHT + 2.0), 0.0);
    canvas.fill(all(-1.0, WIDTH + 2.0), theme.window);
    canvas.fill(all(-1.0, SIDEBAR + 1.0), theme.sidebar);
    canvas.fill(all(SIDEBAR, 1.0), theme.border);
}

/// Paints one item and returns its text. For real controls the canvas may be just their part of the window, as
/// long as its origin is set accordingly.
pub fn paint_item(canvas: &mut Canvas, item: &Item, state: Interaction, theme: &Theme) -> Vec<TextRun> {
    let r = item.rect;
    let mut texts = Vec::new();
    let mut line = |text: &str, rect: Rect, size: f64, weight: Weight, color: Color, align: Align| {
        texts.push(TextRun { text: text.into(), rect, size, weight, color, align, is_wrapped: false });
    };
    match &item.kind {
        Kind::Card => {
            canvas.fill(Shape::Rounded(r, 8.0), theme.card);
            canvas.stroke(Shape::Rounded(r, 8.0), 1.0, theme.border);
        }
        Kind::Line => canvas.fill(Shape::Rounded(r, 0.0), theme.border),
        Kind::Text { text, size, weight, tone, is_secondary } => {
            let color = match tone {
                Tone::Plain if *is_secondary => theme.secondary,
                Tone::Plain => theme.text,
                Tone::Good => theme.good,
                Tone::Warning => theme.warning,
                Tone::Bad => theme.bad,
            };
            texts.push(TextRun {
                text: text.clone(),
                rect: r,
                size: *size,
                weight: *weight,
                color,
                align: Align::Left,
                is_wrapped: true,
            });
        }
        Kind::Progress(fraction) => {
            canvas.fill(Shape::capsule(r), theme.border);
            let done = rect(r.x, r.y, (r.w * fraction.clamp(0.0, 1.0)).max(r.h), r.h);
            canvas.fill(Shape::capsule(done), theme.accent);
        }
        Kind::Nav { title, is_on } => {
            let color = if *is_on { theme.on_accent } else { theme.text };
            if *is_on {
                canvas.fill(Shape::Rounded(r, 7.0), theme.accent);
            } else if state.is_hovered {
                canvas.fill(Shape::Rounded(r, 7.0), theme.border);
            }
            if let Some(Id::Page(page)) = item.id {
                paint_icon(canvas, page, point(r.x + 20.0, r.y + r.h / 2.0), color);
            }
            line(title, rect(r.x + 38.0, r.y, r.w - 44.0, r.h), 14.0, Weight::Regular, color, Align::Left);
        }
        Kind::Toggle { title, detail, is_on } => {
            paint_hover(canvas, r, state, theme);
            let x = r.x + 12.0;
            line(title, rect(x, r.y + 4.0, r.w - 80.0, 20.0), 14.0, Weight::Regular, theme.text, Align::Left);
            line(detail, rect(x, r.y + 24.0, r.w - 80.0, 18.0), 12.0, Weight::Regular, theme.secondary, Align::Left);
            paint_switch(canvas, rect(r.right() - 52.0, r.y + (r.h - 20.0) / 2.0, 40.0, 20.0), *is_on, theme);
        }
        Kind::Radio { title, detail, is_on } => {
            paint_hover(canvas, r, state, theme);
            let center = point(r.x + 21.0, r.y + r.h / 2.0);
            if *is_on {
                canvas.fill(Shape::circle(center, 9.0), theme.accent);
                canvas.fill(Shape::circle(center, 3.6), theme.on_accent);
            } else {
                canvas.fill(Shape::circle(center, 9.0), theme.control);
                canvas.stroke(Shape::circle(center, 9.0), 1.2, theme.control_border);
            }
            let (x, w) = (r.x + 42.0, r.w - 54.0);
            let top = r.y + (r.h - 40.0) / 2.0;
            line(title, rect(x, top + 1.0, w, 20.0), 14.0, Weight::Regular, theme.text, Align::Left);
            line(detail, rect(x, top + 21.0, w, 18.0), 12.0, Weight::Regular, theme.secondary, Align::Left);
        }
        Kind::Button { title, is_primary, has_menu, is_enabled } => {
            let shape = Shape::Rounded(r, 6.0);
            let opacity = if *is_enabled { 1.0 } else { 0.4 };
            let mut face = if *is_primary { theme.accent } else { theme.control };
            if state.is_pressed || state.is_hovered && *is_enabled {
                face = face.mix(theme.text, if state.is_pressed { 0.14 } else { 0.06 });
            }
            canvas.fill(shape, face.alpha(opacity));
            if !*is_primary {
                canvas.stroke(shape, 1.0, theme.control_border.alpha(opacity));
            }
            let base = if *is_primary { theme.on_accent } else { theme.text };
            let color = surface(item, theme).mix(base, opacity);
            if *has_menu {
                line(title, rect(r.x + 12.0, r.y, r.w - 40.0, r.h), 14.0, Weight::Regular, color, Align::Left);
                let (x, y) = (r.right() - 18.0, r.y + r.h / 2.0 + 1.5);
                canvas.fill(Shape::Line(point(x - 4.0, y - 2.0), point(x, y + 2.0), 1.4), theme.secondary);
                canvas.fill(Shape::Line(point(x, y + 2.0), point(x + 4.0, y - 2.0), 1.4), theme.secondary);
            } else {
                line(title, rect(r.x + 4.0, r.y, r.w - 8.0, r.h), 14.0, Weight::Regular, color, Align::Center);
            }
        }
        Kind::Field { .. } => {
            let shape = Shape::Rounded(r, 6.0);
            canvas.fill(shape, theme.control);
            canvas.stroke(shape, 1.0, theme.control_border);
        }
        Kind::List { .. } => {}
    }
    if state.has_focus && !matches!(item.kind, Kind::List { .. }) {
        canvas.stroke(Shape::Rounded(r, 7.0), 2.0, theme.text);
    }
    texts
}

fn paint_hover(canvas: &mut Canvas, r: Rect, state: Interaction, theme: &Theme) {
    if state.is_hovered || state.is_pressed {
        canvas.fill(Shape::Rounded(r, 6.0), theme.hover);
    }
}

fn paint_switch(canvas: &mut Canvas, r: Rect, is_on: bool, theme: &Theme) {
    let shape = Shape::capsule(r);
    let y = r.y + r.h / 2.0;
    if is_on {
        canvas.fill(shape, theme.accent);
        canvas.fill(Shape::circle(point(r.right() - 10.0, y), 6.5), theme.on_accent);
    } else {
        canvas.fill(shape, theme.control);
        canvas.stroke(shape, 1.2, theme.control_border);
        canvas.fill(Shape::circle(point(r.x + 10.0, y), 6.0), theme.secondary);
    }
}

/// Paints one row of a list; `r` is where, relative to the window.
pub fn paint_row(canvas: &mut Canvas, row: &Row, r: Rect, is_selected: bool, has_focus: bool, theme: &Theme) -> Vec<TextRun> {
    canvas.fill(Shape::Rounded(r, 0.0), theme.card);
    let bar = r.inset(5.0, 1.0);
    // In the microphone list the check mark already tells which one is chosen.
    if is_selected && !row.is_checked {
        canvas.fill(Shape::Rounded(bar, 6.0), theme.card.mix(theme.accent, 0.18));
    }
    if is_selected && has_focus {
        canvas.stroke(Shape::Rounded(bar, 6.0), 1.5, theme.text);
    }
    let title_color = if row.is_dimmed { theme.secondary } else { theme.text };
    let mid = r.y + r.h / 2.0;
    let mut right = r.right() - 16.0;
    if row.is_checked {
        let x = right - 6.0;
        canvas.fill(Shape::Line(point(x - 5.0, mid), point(x - 1.5, mid + 3.6), 1.8), theme.accent);
        canvas.fill(Shape::Line(point(x - 1.5, mid + 3.6), point(x + 5.0, mid - 4.0), 1.8), theme.accent);
        right -= 24.0;
    }
    let run = |text: &str, rect: Rect, size: f64, color: Color, align: Align| TextRun {
        text: text.into(),
        rect,
        size,
        weight: Weight::Regular,
        color,
        align,
        is_wrapped: false,
    };
    let x = r.x + 16.0;
    let split = if row.detail.is_empty() { right } else { x + (right - x) * 0.48 };
    let mut texts = vec![run(&row.title, rect(x, r.y, split - x, r.h), 14.0, title_color, Align::Left)];
    if !row.detail.is_empty() {
        texts.push(run(&row.detail, rect(split + 10.0, r.y, right - split - 10.0, r.h), 12.0, theme.secondary, Align::Right));
    }
    texts
}

/// Small line icons for the pages, on a 16-point grid around `c`.
fn paint_icon(canvas: &mut Canvas, page: Page, c: Point, color: Color) {
    let at = |x: f64, y: f64| point(c.x + x, c.y + y);
    let mut line = |a: (f64, f64), b: (f64, f64)| canvas.fill(Shape::Line(at(a.0, a.1), at(b.0, b.1), 1.5), color);
    match page {
        Page::General => {
            // Two sliders.
            line((-6.5, -3.5), (6.5, -3.5));
            line((-6.5, 3.5), (6.5, 3.5));
            canvas.fill(Shape::circle(at(2.5, -3.5), 2.6), color);
            canvas.fill(Shape::circle(at(-2.5, 3.5), 2.6), color);
        }
        Page::Dictionary => {
            canvas.stroke(Shape::Rounded(Rect::centered(c, 12.0, 14.0), 2.0), 1.5, color);
            let mut line = |a: (f64, f64), b: (f64, f64)| canvas.fill(Shape::Line(at(a.0, a.1), at(b.0, b.1), 1.4), color);
            line((-2.8, -2.6), (2.8, -2.6));
            line((-2.8, 0.6), (1.4, 0.6));
        }
        Page::Microphone => {
            line((-5.0, 0.5), (-3.6, 3.2));
            line((-3.6, 3.2), (0.0, 4.6));
            line((0.0, 4.6), (3.6, 3.2));
            line((3.6, 3.2), (5.0, 0.5));
            line((0.0, 4.6), (0.0, 7.0));
            canvas.fill(Shape::capsule(Rect::centered(at(0.0, -2.0), 5.4, 10.0)), color);
        }
        Page::Model => {
            for (x, h) in [(-6.0, 2.0), (-3.0, 5.0), (0.0, 7.0), (3.0, 4.0), (6.0, 1.5)] {
                line((x, -h), (x, h));
            }
        }
        Page::Notch => canvas.stroke(Shape::capsule(Rect::centered(c, 15.0, 8.0)), 1.5, color),
    }
}

/// Paints the whole window into a bitmap, with an approximation of the parts that Windows draws itself.
pub fn preview(view: &View, theme: &Theme, fonts: &Fonts, bold: &Fonts, scale: f64) -> Canvas {
    let mut canvas = Canvas::new((WIDTH * scale) as usize, (HEIGHT * scale) as usize, scale);
    paint_background(&mut canvas, theme);
    for item in view.items() {
        let texts = paint_item(&mut canvas, &item, Interaction::default(), theme);
        draw_texts(&mut canvas, &texts, fonts, bold);
        match (&item.kind, item.id) {
            (Kind::Field { hint, .. }, _) => {
                let run = TextRun {
                    text: (*hint).into(),
                    rect: item.rect.inset(10.0, 0.0),
                    size: 14.0,
                    weight: Weight::Regular,
                    color: theme.secondary,
                    align: Align::Left,
                    is_wrapped: false,
                };
                draw_texts(&mut canvas, &[run], fonts, bold);
            }
            (Kind::List { row_height, .. }, Some(id)) => {
                let is_entries = id == Id::EntryList;
                let rows = if is_entries { view.entry_rows() } else { view.microphone_rows() };
                for (i, row) in rows.iter().enumerate() {
                    let r = rect(item.rect.x, item.rect.y + i as f64 * row_height, item.rect.w, *row_height);
                    if r.bottom() > item.rect.bottom() + 0.5 {
                        break;
                    }
                    let is_selected = is_entries && view.selected_entry == Some(i);
                    let texts = paint_row(&mut canvas, row, r, is_selected, false, theme);
                    draw_texts(&mut canvas, &texts, fonts, bold);
                }
            }
            _ => {}
        }
    }
    canvas
}

fn draw_texts(canvas: &mut Canvas, texts: &[TextRun], fonts: &Fonts, bold: &Fonts) {
    for run in texts {
        let fonts = if run.weight == Weight::Semibold { bold } else { fonts };
        let width = |t: &str| fonts.width(t, run.size);
        let mut lines: Vec<String> = Vec::new();
        if run.is_wrapped {
            for word in run.text.split_whitespace() {
                match lines.last_mut() {
                    Some(line) if width(line) + width(" ") + width(word) <= run.rect.w => {
                        line.push(' ');
                        line.push_str(word);
                    }
                    _ => lines.push(word.into()),
                }
            }
        } else {
            let mut text = run.text.clone();
            while width(&text) > run.rect.w && text.chars().count() > 1 {
                text.pop();
                text = format!("{}…", text.trim_end_matches('…'));
                let cut = text.chars().count().saturating_sub(2);
                text = text.chars().take(cut).chain(['…']).collect();
            }
            lines.push(text);
        }
        let line_height = run.size * 1.36;
        let first = if run.is_wrapped { run.rect.y } else { run.rect.y + (run.rect.h - line_height) / 2.0 };
        for (i, line) in lines.iter().enumerate() {
            let x = match run.align {
                Align::Left => run.rect.x,
                Align::Center => run.rect.x + (run.rect.w - width(line)) / 2.0,
                Align::Right => run.rect.right() - width(line),
            };
            let y = first + i as f64 * line_height + run.size * 1.04;
            fonts.draw(canvas, line, (x, y), run.size, run.color, |_| 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Microphone;
    use std::collections::HashSet;

    fn view(page: Page) -> View {
        View {
            page,
            settings: Settings::default(),
            start_with_windows: true,
            model: ModelState::Ready,
            inputs: vec![Input { id: "a".into(), name: "Headset".into() }],
            default_input: Some("Headset".into()),
            is_microphone_blocked: true,
            entries: Vec::new(),
            selected_entry: None,
            is_editing: false,
            dictionary_message: Some("x".into()),
        }
    }

    #[test]
    fn everything_fits_and_no_controls_overlap() {
        for page in Page::ALL {
            let mut views = vec![view(page)];
            let mut failed = view(page);
            failed.model = ModelState::Failed("no".into());
            failed.is_editing = true;
            failed.inputs = (0..30).map(|i| Input { id: i.to_string(), name: i.to_string() }).collect();
            views.push(failed);
            for view in views {
                let items = view.items();
                let controls: Vec<_> = items.iter().filter(|i| i.id.is_some()).collect();
                let ids: HashSet<_> = controls.iter().map(|i| i.id).collect();
                assert_eq!(ids.len(), controls.len());
                for (i, a) in controls.iter().enumerate() {
                    for b in &controls[i + 1..] {
                        assert!(a.rect.intersection(&b.rect).is_none(), "{:?} {:?}", a.id, b.id);
                    }
                }
                for item in &items {
                    assert!(rect(0.0, 0.0, WIDTH, HEIGHT - 8.0).contains(&item.rect), "{page:?} {item:?}");
                }
            }
        }
    }

    #[test]
    fn an_unplugged_microphone_stays_visible() {
        let mut v = view(Page::Microphone);
        v.settings.microphone = Some(Microphone { id: "gone".into(), name: "Old mic".into() });
        let rows = v.microphone_rows();
        assert_eq!(rows.len(), 3);
        assert!(rows[2].is_checked && rows[2].is_dimmed && !rows[0].is_checked);
        v.settings.microphone = None;
        assert!(v.microphone_rows()[0].is_checked);
    }

    #[test]
    fn download_progress_reads_well() {
        assert_eq!(download_text(100_000_000, 661_000_000, 10_000_000.0, false), "Downloading: 100 of 661 MB, about 60 seconds left");
        assert_eq!(download_text(0, 661_000_000, 0.0, true), "Downloading: 0 of 661 MB, reconnecting…");
        assert!(download_text(0, 661_000_000, 1_000_000.0, false).ends_with("about 12 minutes left"));
    }
}
