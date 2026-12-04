//! Non-interfering gamepad controller support for custom radio & Music Player.
//!
//! Runs directly inside `gameinput::Hub::poll()` over already-sampled physical
//! pad snapshots (XInput and HID controllers including DualSense / DualShock 4),
//! adding zero extra device polling, zero heap allocations on hot polls, and
//! full suppression of gameplay inputs whenever the Music Player drawer is open
//! or a `View + ...` media chord is pressed.

use std::time::{Duration, Instant};

use victory_core::radio::{self, PlayerAction, PlayerUiCommand};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, MENU, PADS, PadState, RIGHT, RIGHT_SHOULDER, UP, VIEW, X, Y,
};

const VIEW_HOLD_DELAY: Duration = Duration::from_millis(180);
const VIEW_TAP_PULSE: Duration = Duration::from_millis(48);
const NAV_REPEAT_DELAY: Duration = Duration::from_millis(320);
const NAV_REPEAT_RATE: Duration = Duration::from_millis(90);
const OPEN_SYNC_GRACE: Duration = Duration::from_millis(160);
const STICK_THRESHOLD: f32 = 0.55;

/// Action buttons that form a non-interfering chord with `VIEW`. Face buttons
/// (`A`/`B`/`X`/`Y`), sticks, and analog triggers are deliberately excluded so
/// gameplay hold/tap prompts (such as holding `Y` on safes or entering/exiting
/// vehicles), driving, and aiming are never intercepted or delayed.
const CHORD_ACTIONS: u32 = UP | DOWN | LEFT | RIGHT | LEFT_SHOULDER | RIGHT_SHOULDER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateState {
    Idle,
    HoldingView { since: Instant },
    ChordActive,
    ReplayTap { until: Instant },
    Passthrough,
}

#[derive(Clone, Copy, Debug, Default)]
struct DirRepeat {
    held: bool,
    next_at: Option<Instant>,
}

impl DirRepeat {
    fn step(&mut self, down: bool, now: Instant) -> bool {
        if !down {
            self.held = false;
            self.next_at = None;
            return false;
        }
        if !self.held {
            self.held = true;
            self.next_at = Some(now + NAV_REPEAT_DELAY);
            return true;
        }
        if self.next_at.is_some_and(|t| now >= t) {
            self.next_at = Some(now + NAV_REPEAT_RATE);
            return true;
        }
        false
    }

    fn reset(&mut self) {
        self.held = false;
        self.next_at = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OutputEvent {
    Action(PlayerAction),
    Ui(PlayerUiCommand),
    ToggleHud,
}

/// Stateful, zero-allocation filter governing controller chords during gameplay
/// and exclusive controller navigation while the Music Player overlay is open.
pub(super) struct PadRadio {
    gate: GateState,
    prev_raw_buttons: u32,
    suppressed_buttons: u32,
    pending_open: Option<(bool, Instant)>,
    nav_dirs: [DirRepeat; 4],
}

impl Default for PadRadio {
    fn default() -> Self {
        Self {
            gate: GateState::Idle,
            prev_raw_buttons: 0,
            suppressed_buttons: 0,
            pending_open: None,
            nav_dirs: [DirRepeat::default(); 4],
        }
    }
}

impl PadRadio {
    pub(super) fn reset(&mut self) {
        self.gate = GateState::Idle;
        self.prev_raw_buttons = 0;
        self.suppressed_buttons = 0;
        self.pending_open = None;
        self.reset_nav();
    }

    fn reset_nav(&mut self) {
        for d in &mut self.nav_dirs {
            d.reset();
        }
    }

    /// Processes physical controller state in-place before delivering to the game.
    pub(super) fn process(&mut self, pads: &mut [Option<PadState>; PADS], focused: bool) {
        let active = focused && !victory_core::menu::is_open() && radio::pad_controls_enabled();
        if !active {
            self.reset();
            return;
        }
        let now = Instant::now();
        let actual_open = radio::is_player_open();
        self.step_with(pads, actual_open, now, emit_live);
    }

    fn step_with(
        &mut self,
        pads: &mut [Option<PadState>; PADS],
        actual_open: bool,
        now: Instant,
        mut sink: impl FnMut(OutputEvent),
    ) {
        if let Some((expected, since)) = self.pending_open
            && (actual_open == expected || now.saturating_duration_since(since) >= OPEN_SYNC_GRACE)
        {
            self.pending_open = None;
        }
        let effective_open = self.pending_open.map_or(actual_open, |(expected, _)| expected);

        let mut any_pad = false;
        let mut raw_buttons = 0u32;
        let mut stick_x = 0.0f32;
        let mut stick_y = 0.0f32;
        for pad in pads.iter().flatten() {
            any_pad = true;
            raw_buttons |= pad.buttons;
            if pad.left_x.abs() > stick_x.abs() {
                stick_x = pad.left_x;
            }
            if pad.left_y.abs() > stick_y.abs() {
                stick_y = pad.left_y;
            }
        }
        if !any_pad {
            self.reset();
            return;
        }

        // Only release suppression once physical buttons are actually let go.
        self.suppressed_buttons &= raw_buttons;
        let raw_pressed = raw_buttons & !self.prev_raw_buttons;

        if effective_open {
            // While Music Player overlay is open, keep all held buttons in the
            // release-guard so closing with B / Start never leaks a tap into GTA.
            self.suppressed_buttons = raw_buttons;
            self.gate = GateState::Idle;
            self.handle_open_nav(raw_buttons, raw_pressed, stick_x, stick_y, now, &mut sink);
            self.prev_raw_buttons = raw_buttons;
            for pad in pads.iter_mut().flatten() {
                *pad = PadState::default();
            }
            return;
        }

        self.reset_nav();
        let mask_now = self.handle_closed_chords(raw_buttons, raw_pressed, now, &mut sink);
        self.prev_raw_buttons = raw_buttons;

        // If `ToggleOpen` just fired on this exact poll, neutralize pads right
        // away so not even a single 8ms frame leaks while the GPU thread opens.
        if self.pending_open.is_some_and(|(open, _)| open) {
            for pad in pads.iter_mut().flatten() {
                *pad = PadState::default();
            }
            return;
        }

        let total_mask = self.suppressed_buttons | mask_now;
        for pad in pads.iter_mut().flatten() {
            pad.buttons &= !total_mask;
            if matches!(self.gate, GateState::ReplayTap { until } if now < until) {
                pad.buttons |= VIEW;
            }
        }
    }

    fn handle_open_nav(
        &mut self,
        raw_buttons: u32,
        raw_pressed: u32,
        stick_x: f32,
        stick_y: f32,
        now: Instant,
        sink: &mut impl FnMut(OutputEvent),
    ) {
        if raw_buttons & VIEW != 0 && raw_pressed & DOWN != 0 {
            self.pending_open = Some((false, now));
            sink(OutputEvent::Ui(PlayerUiCommand::Close));
            return;
        }
        if raw_pressed & MENU != 0 {
            self.pending_open = Some((false, now));
            sink(OutputEvent::Ui(PlayerUiCommand::Close));
            return;
        }
        if raw_pressed & B != 0 {
            sink(OutputEvent::Ui(PlayerUiCommand::BackOrClose));
            return;
        }
        if raw_pressed & A != 0 {
            sink(OutputEvent::Ui(PlayerUiCommand::Activate));
        }
        if raw_pressed & X != 0 {
            sink(OutputEvent::Action(PlayerAction::TogglePause));
        }
        if raw_pressed & Y != 0 {
            sink(OutputEvent::Action(PlayerAction::ToggleShuffle));
        }
        if raw_pressed & RIGHT_SHOULDER != 0 {
            sink(OutputEvent::Action(PlayerAction::Next));
        }
        if raw_pressed & LEFT_SHOULDER != 0 {
            sink(OutputEvent::Action(PlayerAction::Prev));
        }

        let dirs = [
            (raw_buttons & UP != 0 || stick_y > STICK_THRESHOLD, PlayerUiCommand::Up),
            (raw_buttons & DOWN != 0 || stick_y < -STICK_THRESHOLD, PlayerUiCommand::Down),
            (raw_buttons & LEFT != 0 || stick_x < -STICK_THRESHOLD, PlayerUiCommand::Left),
            (raw_buttons & RIGHT != 0 || stick_x > STICK_THRESHOLD, PlayerUiCommand::Right),
        ];
        for (i, (held, cmd)) in dirs.into_iter().enumerate() {
            if self.nav_dirs[i].step(held, now) {
                sink(OutputEvent::Ui(cmd));
            }
        }
    }

    fn handle_closed_chords(
        &mut self,
        raw_buttons: u32,
        raw_pressed: u32,
        now: Instant,
        sink: &mut impl FnMut(OutputEvent),
    ) -> u32 {
        let view_down = raw_buttons & VIEW != 0;
        let view_just_pressed = raw_pressed & VIEW != 0;
        let preheld_chord = (self.prev_raw_buttons & !VIEW) & CHORD_ACTIONS != 0;

        match self.gate {
            GateState::Idle | GateState::ReplayTap { .. } => {
                if let GateState::ReplayTap { until } = self.gate
                    && now >= until
                {
                    self.gate = GateState::Idle;
                }
                if view_just_pressed {
                    if preheld_chord {
                        self.gate = GateState::Passthrough;
                    } else if raw_pressed & CHORD_ACTIONS != 0 {
                        self.gate = GateState::ChordActive;
                        self.dispatch_chord_edges(raw_buttons, raw_pressed, now, sink);
                        return VIEW | CHORD_ACTIONS;
                    } else {
                        self.gate = GateState::HoldingView { since: now };
                        return VIEW;
                    }
                } else if view_down {
                    self.gate = GateState::Passthrough;
                }
                0
            }
            GateState::HoldingView { since } => {
                if !view_down {
                    self.gate = GateState::ReplayTap {
                        until: now + VIEW_TAP_PULSE,
                    };
                    return 0;
                }
                if raw_pressed & CHORD_ACTIONS != 0 {
                    self.gate = GateState::ChordActive;
                    self.dispatch_chord_edges(raw_buttons, raw_pressed, now, sink);
                    return VIEW | CHORD_ACTIONS;
                }
                if now.saturating_duration_since(since) >= VIEW_HOLD_DELAY {
                    self.gate = GateState::Passthrough;
                    return 0;
                }
                VIEW
            }
            GateState::ChordActive => {
                if !view_down {
                    self.gate = GateState::Idle;
                    return 0;
                }
                if raw_pressed & CHORD_ACTIONS != 0 {
                    self.dispatch_chord_edges(raw_buttons, raw_pressed, now, sink);
                }
                self.suppressed_buttons |= raw_buttons & (VIEW | CHORD_ACTIONS);
                VIEW | CHORD_ACTIONS
            }
            GateState::Passthrough => {
                if !view_down {
                    self.gate = GateState::Idle;
                }
                0
            }
        }
    }

    fn dispatch_chord_edges(
        &mut self,
        raw_buttons: u32,
        raw_pressed: u32,
        now: Instant,
        sink: &mut impl FnMut(OutputEvent),
    ) {
        self.suppressed_buttons |= raw_buttons & (VIEW | CHORD_ACTIONS);
        if raw_pressed & DOWN != 0 {
            self.pending_open = Some((true, now));
            sink(OutputEvent::Ui(PlayerUiCommand::ToggleOpen));
        } else if raw_pressed & (RIGHT_SHOULDER | RIGHT) != 0 {
            sink(OutputEvent::Action(PlayerAction::Next));
        } else if raw_pressed & (LEFT_SHOULDER | LEFT) != 0 {
            sink(OutputEvent::Action(PlayerAction::Prev));
        } else if raw_pressed & UP != 0 {
            sink(OutputEvent::ToggleHud);
        }
    }
}

fn emit_live(ev: OutputEvent) {
    match ev {
        OutputEvent::Action(a) => radio::push_action(a),
        OutputEvent::Ui(cmd) => radio::push_ui_command(cmd),
        OutputEvent::ToggleHud => {
            let mode = radio::toggle_hud();
            tracing::info!(?mode, "custom_radio: toggled Now Playing HUD (controller)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pads(pad: PadState) -> [Option<PadState>; PADS] {
        [Some(pad), None, None, None]
    }

    #[test]
    fn quick_view_tap_replays_camera_pulse_without_misfire() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Press VIEW alone -> withheld during 220ms hold gate.
        let mut pads = make_pads(PadState { buttons: VIEW, ..Default::default() });
        pr.step_with(&mut pads, false, t0, |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert!(events.is_empty());

        // Release after 70ms -> replays clean VIEW tap for camera switch.
        let mut pads = make_pads(PadState::default());
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(70), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, VIEW);
        assert!(events.is_empty());

        // After 48ms pulse window expires -> stops asserting VIEW.
        let mut pads = make_pads(PadState::default());
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(130), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);
    }

    #[test]
    fn long_view_hold_passes_through_for_interaction_menu() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        let mut pads = make_pads(PadState { buttons: VIEW, ..Default::default() });
        pr.step_with(&mut pads, false, t0, |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);

        let mut pads = make_pads(PadState { buttons: VIEW, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(240), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, VIEW);
        assert!(events.is_empty());
    }

    #[test]
    fn drifting_rb_before_view_does_not_trigger_track_skip() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Player holds RB (handbrake) while tapping VIEW (camera).
        let mut pads = make_pads(PadState { buttons: RIGHT_SHOULDER, ..Default::default() });
        pr.step_with(&mut pads, false, t0, |e| events.push(e));

        let mut pads = make_pads(PadState { buttons: RIGHT_SHOULDER | VIEW, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(16), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, RIGHT_SHOULDER | VIEW);
        assert!(events.is_empty());
    }

    #[test]
    fn view_rb_skips_track_without_stopping_driving_or_leaking_rb() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Driving with gas + steering while pressing VIEW.
        let mut pads = make_pads(PadState {
            buttons: VIEW,
            left_x: -0.6,
            right_trigger: 1.0,
            ..Default::default()
        });
        pr.step_with(&mut pads, false, t0, |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[0].unwrap().right_trigger, 1.0);
        assert_eq!(pads[0].unwrap().left_x, -0.6);

        // Press RB within 80ms -> skips track, masks VIEW+RB, keeps driving intact.
        let mut pads = make_pads(PadState {
            buttons: VIEW | RIGHT_SHOULDER,
            left_x: -0.6,
            right_trigger: 1.0,
            ..Default::default()
        });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(80), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[0].unwrap().right_trigger, 1.0);
        assert_eq!(events, vec![OutputEvent::Action(PlayerAction::Next)]);

        // Release VIEW early while RB is still held briefly -> RB remains masked!
        let mut pads = make_pads(PadState { buttons: RIGHT_SHOULDER, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(120), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);

        // Release RB -> clean slate.
        let mut pads = make_pads(PadState::default());
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(150), |e| events.push(e));
        let mut pads = make_pads(PadState { buttons: RIGHT_SHOULDER, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(170), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, RIGHT_SHOULDER);
    }

    #[test]
    fn player_open_suppresses_all_game_inputs_and_guards_b_release_on_close() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Open with View + D-Pad Down.
        let mut pads = make_pads(PadState {
            buttons: VIEW | DOWN,
            left_y: 0.9,
            right_trigger: 1.0,
            ..Default::default()
        });
        pr.step_with(&mut pads, false, t0, |e| events.push(e));
        assert_eq!(events, vec![OutputEvent::Ui(PlayerUiCommand::ToggleOpen)]);
        assert_eq!(pads[0].unwrap(), PadState::default());

        // Release Down cleanly.
        let mut pads = make_pads(PadState::default());
        pr.step_with(&mut pads, true, t0 + Duration::from_millis(16), |e| events.push(e));

        // Next frame GPU has opened player: stick down scrolls, all game axes suppressed!
        let mut pads = make_pads(PadState {
            buttons: A,
            left_y: -0.9,
            right_trigger: 1.0,
            ..Default::default()
        });
        pr.step_with(&mut pads, true, t0 + Duration::from_millis(32), |e| events.push(e));
        assert_eq!(pads[0].unwrap(), PadState::default());
        assert!(events.contains(&OutputEvent::Ui(PlayerUiCommand::Activate)));

        // Press B to close.
        let mut pads = make_pads(PadState { buttons: B, ..Default::default() });
        pr.step_with(&mut pads, true, t0 + Duration::from_millis(64), |e| events.push(e));
        assert_eq!(pads[0].unwrap(), PadState::default());
        assert_eq!(events.last(), Some(&OutputEvent::Ui(PlayerUiCommand::BackOrClose)));

        // Frame after GPU closes while B is STILL physically held -> B stays masked from GTA!
        let mut pads = make_pads(PadState { buttons: B, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(88), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons, 0);
    }

    #[test]
    fn holding_y_passes_through_uninterrupted_even_with_view_tapped() {
        let mut pr = PadRadio::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Hold Y continuously across 600ms (safe crack / vehicle exit) -> zero dropouts.
        for ms in (0..=600).step_by(8) {
            let mut pads = make_pads(PadState { buttons: Y, ..Default::default() });
            pr.step_with(&mut pads, false, t0 + Duration::from_millis(ms), |e| events.push(e));
            assert_eq!(pads[0].unwrap().buttons, Y);
        }
        assert!(events.is_empty());

        // Even if View is pressed together with Y while closed, neither triggers a
        // player chord nor drops Y hold; same if View is tapped right before Y.
        let mut pads = make_pads(PadState { buttons: VIEW | Y, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(616), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons & Y, Y);
        assert!(events.is_empty());

        let mut pads = make_pads(PadState::default());
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(650), |e| events.push(e));
        let mut pads = make_pads(PadState { buttons: VIEW, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(670), |e| events.push(e));
        let mut pads = make_pads(PadState { buttons: VIEW | Y, ..Default::default() });
        pr.step_with(&mut pads, false, t0 + Duration::from_millis(710), |e| events.push(e));
        assert_eq!(pads[0].unwrap().buttons & Y, Y);
        assert!(events.is_empty());
    }
}
