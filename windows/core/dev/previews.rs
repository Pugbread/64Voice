//! Pictures of everything 64Voice draws, for looking at them on a machine without Windows. Text comes out in
//! this machine's fonts instead of Segoe UI.

use std::fs;
use std::path::Path;

use voice_core::dictionary::Entry;
use voice_core::models::Model;
use voice_core::notch::Phase;
use voice_core::notch::paint::{Notch, PANEL};
use voice_core::settings::{Microphone, Settings};
use voice_core::ui::settings::{Input, ModelState, Page, View, preview};
use voice_core::ui::{Canvas, Color, Fonts, Theme, icon, png};

const FACES: [(&str, &str); 3] = [
    ("C:\\Windows\\Fonts\\segoeui.ttf", "C:\\Windows\\Fonts\\seguisb.ttf"),
    ("/System/Library/Fonts/Supplemental/Arial.ttf", "/System/Library/Fonts/Supplemental/Arial Bold.ttf"),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
];

fn font(is_bold: bool) -> Result<Fonts, String> {
    let paths = FACES.map(|(regular, bold)| if is_bold { bold } else { regular });
    Fonts::new(paths.iter().filter_map(|p| fs::read(p).ok())).ok_or("no usable font found".into())
}

pub fn render(folder: &Path) -> Result<(), String> {
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let save = |name: &str, canvas: &Canvas| {
        fs::write(folder.join(name), png::encode(canvas, Some([255; 3]))).map_err(|e| e.to_string())
    };
    save("notch.png", &notch_sheet()?)?;
    for size in [16, 24, 32, 256] {
        save(&format!("icon-{size}.png"), &icon::app(size))?;
        save(&format!("tray-{size}.png"), &icon::tray(size, Color::gray(0.1), Some(Color::hex(0xF5_9E_0B))))?;
    }
    let (regular, bold) = (font(false)?, font(true)?);
    for (name, theme) in [("light", Theme::LIGHT), ("dark", Theme::DARK)] {
        for (page, view) in views() {
            save(&format!("settings-{page}-{name}.png"), &preview(&view, &theme, &regular, &bold, 1.5))?;
        }
    }
    Ok(())
}

/// Every state of the notch on a dark and on a light background, one row each.
fn notch_sheet() -> Result<Canvas, String> {
    const DPI: f64 = 2.0;
    let long = "so I think we should move the meeting to Thursday because Friday does not work for everyone";
    let states: [(Phase, &str, f64, f64); 9] = [
        (Phase::Listening, "", 0.0, 1.0),
        (Phase::Listening, "", 0.8, 1.0),
        (Phase::Listening, "Send the draft", 0.6, 1.0),
        (Phase::Listening, long, 0.5, 1.0),
        (Phase::Transcribing, "", 0.0, 1.0),
        (Phase::Transcribing, long, 0.0, 1.0),
        (Phase::Done, "", 0.0, 1.0),
        (Phase::Error("Couldn't paste. Copied instead".into()), "", 0.0, 1.0),
        (Phase::Listening, "", 0.4, 0.5),
    ];
    let (w, h) = ((PANEL.0 * DPI) as usize, (PANEL.1 * DPI) as usize);
    let mut sheet = Canvas::new(w * 2, h * states.len(), DPI);
    for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
        *pixel = if i % (w * 2) < w { [30, 28, 28, 255] } else { [250, 248, 247, 255] };
    }
    let mut picture = Canvas::new(0, 0, 1.0);
    for (row, (phase, text, level, scale)) in states.into_iter().enumerate() {
        let mut notch = Notch::new(font(false)?);
        notch.reset(phase, false, 10.0);
        notch.set_transcript(text, 10.0);
        notch.set_level(level as f32);
        let mut now = 10.0;
        for _ in 0..90 {
            now += 1.0 / 60.0;
            let width = notch.width();
            notch.paint(&mut picture, now, width, scale, DPI);
        }
        for side in 0..2 {
            for y in 0..h {
                for x in 0..w {
                    let over = picture.pixels[y * w + x];
                    let under = &mut sheet.pixels[(row * h + y) * w * 2 + side * w + x];
                    let keep = 255 - u32::from(over[3]);
                    for (u, o) in under.iter_mut().zip(over) {
                        *u = (u32::from(o) + u32::from(*u) * keep / 255).min(255) as u8;
                    }
                }
            }
        }
    }
    Ok(sheet)
}

fn views() -> Vec<(&'static str, View)> {
    let entry = |text: &str, aliases: &[&str], enabled| {
        let mut entry = Entry::new(text, aliases);
        entry.enabled = enabled;
        entry
    };
    let base = View {
        page: Page::General,
        settings: Settings::default(),
        start_with_windows: true,
        model: ModelState::Ready,
        inputs: vec![
            Input { id: "a".into(), name: "Microphone Array (Realtek(R) Audio)".into() },
            Input { id: "b".into(), name: "Headset (USB Audio Device)".into() },
        ],
        default_input: Some("Microphone Array (Realtek(R) Audio)".into()),
        is_microphone_blocked: false,
        entries: vec![
            entry("Roblox", &["row blocks", "rob locks"], true),
            entry("Kubernetes", &[], true),
            entry("Saoirse", &["seer sha"], true),
            entry("Reykjavik", &[], false),
        ],
        selected_entry: Some(1),
        is_editing: false,
        dictionary_message: None,
    };
    let mut empty = base.clone();
    (empty.page, empty.entries, empty.selected_entry) = (Page::Dictionary, Vec::new(), None);
    let mut trouble = base.clone();
    trouble.page = Page::Microphone;
    trouble.is_microphone_blocked = true;
    trouble.settings.microphone = Some(Microphone { id: "c".into(), name: "Podcast mic".into() });
    let mut broken = View { page: Page::Dictionary, is_editing: true, ..base.clone() };
    broken.dictionary_message = Some(
        "dictionary.json can't be used. Entry 2 has no “text”. Changes are off until it is fixed.".into(),
    );
    let total = Model::English.size();
    let downloading =
        ModelState::Downloading { done: total / 3, total, speed: 11_000_000.0, is_retrying: false };
    let failed = ModelState::Failed(
        "No internet connection. The speech model has to be downloaded once; after that 64Voice works offline.".into(),
    );
    vec![
        ("general", base.clone()),
        ("dictionary", View { page: Page::Dictionary, ..base.clone() }),
        ("dictionary-empty", empty),
        ("dictionary-broken", broken),
        ("microphone", trouble),
        ("model", View { page: Page::Model, ..base.clone() }),
        ("model-downloading", View { page: Page::Model, model: downloading, ..base.clone() }),
        ("model-failed", View { page: Page::Model, model: failed, ..base.clone() }),
        ("notch", View { page: Page::Notch, ..base }),
    ]
}
