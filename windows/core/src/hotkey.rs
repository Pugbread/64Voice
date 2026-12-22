//! Decides what each keystroke means for the dictation key.
//!
//! This is the logic inside the low-level keyboard hook, kept free of Windows calls so it can be tested: it
//! only looks at the event and its own state. What happens as a result is up to the caller, outside the hook.

/// Virtual-key codes used here.
pub mod vk {
    pub const PAUSE: u16 = 0x13;
    pub const CAPS_LOCK: u16 = 0x14;
    pub const ESCAPE: u16 = 0x1B;
    pub const INSERT: u16 = 0x2D;
    pub const LEFT_WIN: u16 = 0x5B;
    pub const RIGHT_WIN: u16 = 0x5C;
    pub const APPS: u16 = 0x5D;
    pub const F9: u16 = 0x78;
    pub const F24: u16 = 0x87;
    pub const SCROLL_LOCK: u16 = 0x91;
    pub const LEFT_SHIFT: u16 = 0xA0;
    pub const RIGHT_SHIFT: u16 = 0xA1;
    pub const LEFT_CTRL: u16 = 0xA2;
    pub const RIGHT_CTRL: u16 = 0xA3;
    pub const LEFT_ALT: u16 = 0xA4;
    pub const RIGHT_ALT: u16 = 0xA5;
    pub const BROWSER_BACK: u16 = 0xA6;
    pub const LAUNCH_APP2: u16 = 0xB7;
    /// Assigned to nothing. Pressing it while Alt is down keeps the release from opening a menu.
    pub const UNASSIGNED: u16 = 0xE8;
}

/// Scan code of the Left Ctrl that Windows makes up before Right Alt on layouts with AltGr.
const PHANTOM_CTRL_SCAN: u32 = 0x21D;

/// The keys that can start a dictation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hotkey {
    #[default]
    RightAlt,
    RightCtrl,
    Menu,
    CapsLock,
    ScrollLock,
    Pause,
    F9,
}

impl Hotkey {
    pub const ALL: [Self; 7] =
        [Self::RightAlt, Self::RightCtrl, Self::Menu, Self::CapsLock, Self::ScrollLock, Self::Pause, Self::F9];

    pub fn key(self) -> &'static str {
        match self {
            Self::RightAlt => "rightAlt",
            Self::RightCtrl => "rightCtrl",
            Self::Menu => "menu",
            Self::CapsLock => "capsLock",
            Self::ScrollLock => "scrollLock",
            Self::Pause => "pause",
            Self::F9 => "f9",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::RightAlt => "Right Alt (AltGr)",
            Self::RightCtrl => "Right Ctrl",
            Self::Menu => "Menu key",
            Self::CapsLock => "Caps Lock",
            Self::ScrollLock => "Scroll Lock",
            Self::Pause => "Pause",
            Self::F9 => "F9",
        }
    }

    /// For running text: "Hold … and speak".
    pub fn short_title(self) -> &'static str {
        match self {
            Self::RightAlt => "Right Alt",
            other => other.title(),
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Self::RightAlt => vk::RIGHT_ALT,
            Self::RightCtrl => vk::RIGHT_CTRL,
            Self::Menu => vk::APPS,
            Self::CapsLock => vk::CAPS_LOCK,
            Self::ScrollLock => vk::SCROLL_LOCK,
            Self::Pause => vk::PAUSE,
            Self::F9 => vk::F9,
        }
    }

    /// Modifiers do nothing on their own, so apps may keep seeing them and shortcuts go on working. Any other
    /// key would also do its usual job, so it is taken away from apps while it is the dictation key.
    pub fn is_modifier(self) -> bool {
        matches!(self, Self::RightAlt | Self::RightCtrl)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct KeyEvent {
    pub vk: u16,
    pub scan: u32,
    pub is_down: bool,
    /// Sent by 64Voice itself.
    pub is_own: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Always followed by exactly one `Up`.
    Down,
    Up,
    /// Another key was pressed while the hotkey was down. At most once per press.
    Chord,
    /// Esc, while it was asked for.
    Escape,
}

/// What the hook should do with an event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Keep the event from reaching any app.
    pub swallow: bool,
    /// Press the unassigned key now, so releasing Alt doesn't move the focus to a menu bar.
    pub mask_menu: bool,
    pub events: [Option<HotkeyEvent>; 2],
}

impl Verdict {
    fn emit(&mut self, event: HotkeyEvent) {
        let free = self.events.iter_mut().find(|e| e.is_none()).expect("no event causes more than two");
        *free = Some(event);
    }
}

#[derive(Default)]
pub struct HotkeyMachine {
    hotkey: Hotkey,
    /// Modifiers that are down, one bit each, from `LEFT_SHIFT` to `RIGHT_ALT`, then the Windows keys.
    modifiers: u8,
    is_held: bool,
    /// `Down` was reported for this press; false if it began as a chord.
    is_reported: bool,
    is_chord: bool,
    /// The press is hidden from apps, so its release has to be as well.
    is_swallowed: bool,
    is_altgr: bool,
    wants_escape: bool,
    escape_swallowed: bool,
}

impl HotkeyMachine {
    pub fn new(hotkey: Hotkey) -> Self {
        Self { hotkey, ..Self::default() }
    }

    /// Changing the key ends a press in progress.
    pub fn set_hotkey(&mut self, hotkey: Hotkey) -> Verdict {
        let verdict = self.reset();
        self.hotkey = hotkey;
        verdict
    }

    /// While set, Esc cancels the dictation instead of reaching the app in front.
    pub fn set_wants_escape(&mut self, wanted: bool) {
        self.wants_escape = wanted;
    }

    /// The modifier hotkey that is believed to be down. Releases can get lost, for example when the lock
    /// screen appears, so the caller should now and then compare this with the real keyboard.
    pub fn held_modifier(&self) -> Option<u16> {
        (self.is_held && self.hotkey.is_modifier()).then(|| self.hotkey.code())
    }

    /// Compares the other modifiers with the real keyboard. A release can go unseen, for example in an
    /// administrator's window, and would make every later press of the hotkey look like part of a shortcut.
    pub fn forget_released(&mut self, is_down: impl Fn(u16) -> bool) {
        for code in (vk::LEFT_SHIFT..=vk::RIGHT_ALT).chain([vk::LEFT_WIN, vk::RIGHT_WIN]) {
            if self.modifiers & modifier_bit(code) != 0 && !is_down(code) {
                self.modifiers &= !modifier_bit(code);
            }
        }
    }

    pub fn hotkey(&self) -> Hotkey {
        self.hotkey
    }

    /// Forgets every key that is down. For when events have certainly been missed.
    pub fn reset(&mut self) -> Verdict {
        let mut verdict = Verdict::default();
        self.release(&mut verdict);
        *self = Self { hotkey: self.hotkey, wants_escape: self.wants_escape, ..Self::default() };
        verdict
    }

    fn release(&mut self, verdict: &mut Verdict) {
        if self.is_held && self.is_reported {
            verdict.emit(HotkeyEvent::Up);
        }
        (self.is_held, self.is_reported, self.is_chord) = (false, false, false);
    }

    pub fn handle(&mut self, event: KeyEvent) -> Verdict {
        let mut verdict = Verdict::default();
        if event.is_own {
            return verdict;
        }
        if event.scan == PHANTOM_CTRL_SCAN && event.vk == vk::LEFT_CTRL {
            // Not a key anyone pressed. It does tell that the Right Alt after it is an AltGr.
            self.is_altgr = event.is_down;
            return verdict;
        }

        let others_before = self.modifiers & !modifier_bit(self.hotkey.code());
        let bit = modifier_bit(event.vk);
        if event.is_down {
            self.modifiers |= bit;
        } else {
            self.modifiers &= !bit;
        }

        if event.vk == self.hotkey.code() {
            self.handle_hotkey(event, others_before != 0, &mut verdict);
        } else if event.vk == vk::ESCAPE && (self.escape_swallowed || self.wants_escape) {
            self.handle_escape(event, others_before, &mut verdict);
        } else if event.is_down && self.is_reported && !self.is_chord && makes_chord(event.vk) {
            self.is_chord = true;
            verdict.emit(HotkeyEvent::Chord);
        }
        verdict
    }

    fn handle_hotkey(&mut self, event: KeyEvent, has_other_modifiers: bool, verdict: &mut Verdict) {
        if !event.is_down {
            verdict.swallow = std::mem::take(&mut self.is_swallowed);
            self.release(verdict);
            return;
        }
        if !self.is_held {
            self.is_held = true;
            self.is_chord = false;
            // With another modifier already down it is somebody else's shortcut.
            self.is_reported = !has_other_modifiers;
            self.is_swallowed = self.is_reported && !self.hotkey.is_modifier();
            if self.is_reported {
                verdict.emit(HotkeyEvent::Down);
                // AltGr counts as Ctrl+Alt, which doesn't open menus.
                verdict.mask_menu = self.hotkey == Hotkey::RightAlt && !self.is_altgr;
            }
        }
        verdict.swallow = self.is_swallowed;
    }

    fn handle_escape(&mut self, event: KeyEvent, others: u8, verdict: &mut Verdict) {
        if !event.is_down {
            verdict.swallow = std::mem::take(&mut self.escape_swallowed);
            return;
        }
        if self.escape_swallowed {
            verdict.swallow = true; // auto-repeat
            return;
        }
        // Ctrl+Esc, Alt+Esc and Win+Esc belong to Windows.
        let shift = modifier_bit(vk::LEFT_SHIFT) | modifier_bit(vk::RIGHT_SHIFT);
        if others & !shift == 0 {
            self.escape_swallowed = true;
            verdict.swallow = true;
            verdict.emit(HotkeyEvent::Escape);
        }
    }
}

fn modifier_bit(code: u16) -> u8 {
    match code {
        vk::LEFT_SHIFT..=vk::RIGHT_ALT => 1 << (code - vk::LEFT_SHIFT),
        vk::LEFT_WIN | vk::RIGHT_WIN => 1 << (6 + code - vk::LEFT_WIN),
        _ => 0,
    }
}

/// Volume, media and browser keys are pressed for their own sake, not together with the dictation key.
fn makes_chord(code: u16) -> bool {
    !matches!(code, vk::BROWSER_BACK..=vk::LAUNCH_APP2 | vk::UNASSIGNED | 0 | 0xFF)
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::{Chord, Down, Escape, Up};

    const A: u16 = 0x41;

    struct Keyboard(HotkeyMachine);

    impl Keyboard {
        fn new(hotkey: Hotkey) -> Self {
            Self(HotkeyMachine::new(hotkey))
        }
        fn send(&mut self, vk: u16, scan: u32, is_down: bool) -> (Vec<HotkeyEvent>, bool, bool) {
            let v = self.0.handle(KeyEvent { vk, scan, is_down, is_own: false });
            (v.events.into_iter().flatten().collect(), v.swallow, v.mask_menu)
        }
        fn down(&mut self, vk: u16) -> (Vec<HotkeyEvent>, bool) {
            let (events, swallow, _) = self.send(vk, 0, true);
            (events, swallow)
        }
        fn up(&mut self, vk: u16) -> (Vec<HotkeyEvent>, bool) {
            let (events, swallow, _) = self.send(vk, 0, false);
            (events, swallow)
        }
    }

    #[test]
    fn a_plain_press_reports_down_and_up_once() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        assert_eq!(k.send(vk::RIGHT_ALT, 0x38, true), (vec![Down], false, true));
        assert_eq!(k.send(vk::RIGHT_ALT, 0x38, true), (vec![], false, false), "auto-repeat");
        assert_eq!(k.up(vk::RIGHT_ALT), (vec![Up], false));
        assert_eq!(k.up(vk::RIGHT_ALT), (vec![], false));
    }

    #[test]
    fn altgr_typing_is_a_chord_and_nothing_is_swallowed() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        // AltGr+2 on a German or Nordic layout, as Windows delivers it.
        assert_eq!(k.send(vk::LEFT_CTRL, 0x21D, true), (vec![], false, false));
        assert_eq!(k.send(vk::RIGHT_ALT, 0x38, true), (vec![Down], false, false), "no menu to mask with AltGr");
        assert_eq!(k.down(0x32), (vec![Chord], false));
        assert_eq!(k.up(0x32), (vec![], false));
        assert_eq!(k.down(0x37), (vec![], false), "one chord per press");
        assert_eq!(k.send(vk::LEFT_CTRL, 0x21D, false), (vec![], false, false));
        assert_eq!(k.up(vk::RIGHT_ALT), (vec![Up], false));
    }

    #[test]
    fn a_modifier_released_unseen_does_not_block_the_hotkey() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        k.down(vk::LEFT_SHIFT);
        k.down(vk::LEFT_WIN);
        k.0.forget_released(|code| code == vk::LEFT_WIN);
        assert_eq!(k.down(vk::RIGHT_ALT), (vec![], false), "Win is still down");
        k.up(vk::RIGHT_ALT);
        k.0.forget_released(|_| false);
        assert_eq!(k.down(vk::RIGHT_ALT), (vec![Down], false));
    }

    #[test]
    fn a_real_ctrl_before_the_hotkey_makes_it_a_shortcut() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        k.send(vk::LEFT_CTRL, 0x1D, true);
        assert_eq!(k.down(vk::RIGHT_ALT), (vec![], false));
        assert_eq!(k.down(A), (vec![], false));
        assert_eq!(k.up(vk::RIGHT_ALT), (vec![], false));
        k.up(vk::LEFT_CTRL);
        assert_eq!(k.down(vk::RIGHT_ALT).0, [Down]);
    }

    #[test]
    fn keys_with_a_job_of_their_own_are_hidden_from_apps() {
        for hotkey in [Hotkey::CapsLock, Hotkey::Menu, Hotkey::F9, Hotkey::Pause, Hotkey::ScrollLock] {
            let mut k = Keyboard::new(hotkey);
            assert_eq!(k.down(hotkey.code()), (vec![Down], true));
            assert_eq!(k.down(hotkey.code()), (vec![], true));
            assert_eq!(k.up(hotkey.code()), (vec![Up], true));
            // Shift+F9 and friends still belong to the app.
            k.down(vk::LEFT_SHIFT);
            assert_eq!(k.down(hotkey.code()), (vec![], false));
            assert_eq!(k.up(hotkey.code()), (vec![], false));
        }
    }

    #[test]
    fn escape_is_taken_only_when_asked_and_only_alone() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        assert_eq!(k.down(vk::ESCAPE), (vec![], false));
        k.up(vk::ESCAPE);
        k.0.set_wants_escape(true);
        assert_eq!(k.down(vk::ESCAPE), (vec![Escape], true));
        assert_eq!(k.down(vk::ESCAPE), (vec![], true));
        // The dictation is over now, but the release still belongs to the swallowed press.
        k.0.set_wants_escape(false);
        assert_eq!(k.up(vk::ESCAPE), (vec![], true));
        assert_eq!(k.down(vk::ESCAPE), (vec![], false));
        k.up(vk::ESCAPE);

        k.0.set_wants_escape(true);
        k.send(vk::LEFT_CTRL, 0x1D, true);
        assert_eq!(k.down(vk::ESCAPE), (vec![], false), "Ctrl+Esc opens the Start menu");
        assert_eq!(k.up(vk::ESCAPE), (vec![], false));
        k.up(vk::LEFT_CTRL);
        // Holding the hotkey itself doesn't count.
        k.down(vk::RIGHT_ALT);
        assert_eq!(k.down(vk::ESCAPE), (vec![Escape], true));
    }

    #[test]
    fn volume_keys_and_our_own_keystrokes_do_not_interrupt() {
        let mut k = Keyboard::new(Hotkey::RightCtrl);
        k.down(vk::RIGHT_CTRL);
        assert_eq!(k.down(0xAF).0, [], "volume up");
        let own = KeyEvent { vk: 0x56, scan: 0, is_down: true, is_own: true };
        assert_eq!(k.0.handle(own), Verdict::default());
        assert_eq!(k.down(vk::LEFT_SHIFT).0, [Chord]);
    }

    #[test]
    fn a_lost_release_can_be_healed() {
        let mut k = Keyboard::new(Hotkey::RightAlt);
        k.down(vk::RIGHT_ALT);
        assert_eq!(k.0.held_modifier(), Some(vk::RIGHT_ALT));
        assert_eq!(k.0.reset().events[0], Some(Up));
        assert_eq!(k.0.held_modifier(), None);
        assert_eq!(k.down(vk::RIGHT_ALT).0, [Down]);
        assert_eq!(k.0.set_hotkey(Hotkey::F9).events[0], Some(Up));
        assert_eq!(k.down(vk::F9).0, [Down]);
    }
}
