use std::time::{Duration, Instant};

use crate::config::Config;

#[derive(Debug, Clone, Copy)]
pub struct TouchContact {
    pub id: u32,
    /// Normalized 0.0 (left) .. 1.0 (right).
    pub x: f32,
    /// Normalized 0.0 (top) .. 1.0 (bottom).
    pub y: f32,
    pub confidence: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureMode {
    /// Double-tap action (screen brightness on right edge, keyboard backlight on left edge).
    Primary,
    /// Triple-tap action (speaker volume on right edge).
    Secondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureEvent {
    None,
    /// Entered adjustment mode.
    EnterMode(GestureMode),
    /// User slid finger up/down to a new target value.
    SetValue(GestureMode, u8),
    /// Exited adjustment mode (fade out OSD if enabled, unlock cursor).
    ExitMode(GestureMode),
}

#[derive(Debug, Clone)]
enum State {
    Idle,
    FirstTapDown {
        id: u32,
        start_x: f32,
        start_y: f32,
        start_time: Instant,
        max_move: f32,
    },
    FirstTapUp {
        x: f32,
        y: f32,
        up_time: Instant,
    },
    /// Second tap is currently held down on a zone that supports triple-tap.
    /// If the user slides vertically or holds past `tap_max_duration_ms`, we commit to `Primary`.
    /// If the user lifts quickly, we wait in `SecondTapUp` to see if a 3rd tap arrives.
    SecondTapDown {
        id: u32,
        start_x: f32,
        start_y: f32,
        start_time: Instant,
        max_move: f32,
    },
    SecondTapUp {
        x: f32,
        y: f32,
        up_time: Instant,
    },
    Active {
        mode: GestureMode,
        id: u32,
        anchor_y: f32,
        last_y: f32,
        value_f: f32,
        last_sent: u8,
        moved: bool,
        last_event: Instant,
    },
    Armed {
        mode: GestureMode,
        deadline: Instant,
    },
}

const ACTIVE_DRAG_DEADZONE: f32 = 0.008;
const ACTIVE_SAFETY_TIMEOUT_MS: u64 = 2500;

#[derive(Debug, Clone)]
pub struct ZoneSpec {
    pub x_min: f32,
    pub x_max: f32,
    pub y_min: f32,
    pub y_max: f32,
    pub min_val: u8,
    pub max_val: u8,
    /// Value change corresponding to sliding across the entire trackpad height (0.0 -> 1.0).
    pub units_per_full_height: f32,
    /// Optional triple-tap mode configuration.
    pub enable_triple_tap: bool,
    pub secondary_min_val: u8,
    pub secondary_max_val: u8,
    pub secondary_units_per_full_height: f32,
}

impl ZoneSpec {
    pub fn right_screen_and_volume(cfg: &Config) -> Self {
        Self {
            x_min: cfg.zone_x_min,
            x_max: 1.0,
            y_min: cfg.zone_y_min,
            y_max: cfg.zone_y_max,
            min_val: cfg.min_brightness,
            max_val: cfg.max_brightness,
            units_per_full_height: 100.0 * cfg.sensitivity,
            enable_triple_tap: true,
            secondary_min_val: 0,
            secondary_max_val: 100,
            secondary_units_per_full_height: 100.0 * cfg.volume_sensitivity,
        }
    }

    pub fn left_keyboard(cfg: &Config) -> Self {
        Self {
            x_min: 0.0,
            x_max: cfg.left_zone_x_max,
            y_min: cfg.zone_y_min,
            y_max: cfg.zone_y_max,
            min_val: 0,
            max_val: cfg.kbd_max_level,
            units_per_full_height: cfg.kbd_sensitivity,
            enable_triple_tap: false,
            secondary_min_val: 0,
            secondary_max_val: 0,
            secondary_units_per_full_height: 0.0,
        }
    }

    fn bounds(&self, mode: GestureMode) -> (u8, u8, f32) {
        match mode {
            GestureMode::Primary => (self.min_val, self.max_val, self.units_per_full_height),
            GestureMode::Secondary => (
                self.secondary_min_val,
                self.secondary_max_val,
                self.secondary_units_per_full_height,
            ),
        }
    }
}

pub struct GestureDetector {
    cfg: Config,
    zone: ZoneSpec,
    state: State,
}

impl GestureDetector {
    pub fn new(cfg: Config, zone: ZoneSpec) -> Self {
        Self {
            cfg,
            zone,
            state: State::Idle,
        }
    }

    pub fn is_actively_adjusting(&self) -> bool {
        matches!(self.state, State::Active { .. })
    }

    pub fn is_in_mode(&self) -> bool {
        matches!(self.state, State::Active { .. } | State::Armed { .. })
    }

    pub fn reset(&mut self) -> GestureEvent {
        let mode = match self.state {
            State::Active { mode, .. } | State::Armed { mode, .. } => Some(mode),
            _ => None,
        };
        self.state = State::Idle;
        match mode {
            Some(m) => GestureEvent::ExitMode(m),
            None => GestureEvent::None,
        }
    }

    fn in_zone(&self, x: f32, y: f32, y_margin: f32) -> bool {
        x >= self.zone.x_min
            && x <= self.zone.x_max
            && y >= (self.zone.y_min - y_margin).max(0.0)
            && y <= (self.zone.y_max + y_margin).min(1.0)
    }

    #[inline]
    fn dist(x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
        let dx = x1 - x2;
        let dy = y1 - y2;
        (dx * dx + dy * dy).sqrt()
    }

    fn enter_active(
        &mut self,
        mode: GestureMode,
        id: u32,
        anchor_y: f32,
        current_value: u8,
        now: Instant,
    ) -> GestureEvent {
        let (min_v, max_v, _) = self.zone.bounds(mode);
        let clamped = current_value.clamp(min_v, max_v);
        self.state = State::Active {
            mode,
            id,
            anchor_y,
            last_y: anchor_y,
            value_f: clamped as f32,
            last_sent: clamped,
            moved: false,
            last_event: now,
        };
        GestureEvent::EnterMode(mode)
    }

    pub fn tick(&mut self, now: Instant, primary_value: u8) -> GestureEvent {
        match self.state.clone() {
            State::FirstTapUp { up_time, .. } => {
                if now.saturating_duration_since(up_time)
                    > Duration::from_millis(self.cfg.double_tap_gap_ms)
                {
                    self.state = State::Idle;
                }
                GestureEvent::None
            }
            State::SecondTapDown {
                id,
                start_y,
                start_time,
                ..
            } => {
                // Held past tap_max_duration_ms without lifting: user wants double-tap + slide (Primary).
                if now.saturating_duration_since(start_time)
                    > Duration::from_millis(self.cfg.tap_max_duration_ms)
                {
                    return self.enter_active(
                        GestureMode::Primary,
                        id,
                        start_y,
                        primary_value,
                        now,
                    );
                }
                GestureEvent::None
            }
            State::SecondTapUp { up_time, .. } => {
                // Gap expired with no 3rd tap: commit to Primary Armed so double-tap-lift-then-slide still works!
                if now.saturating_duration_since(up_time)
                    > Duration::from_millis(self.cfg.double_tap_gap_ms)
                {
                    self.state = State::Armed {
                        mode: GestureMode::Primary,
                        deadline: now + Duration::from_millis(self.cfg.reentry_grace_ms),
                    };
                    return GestureEvent::EnterMode(GestureMode::Primary);
                }
                GestureEvent::None
            }
            State::Armed { mode, deadline } => {
                if now >= deadline {
                    self.state = State::Idle;
                    GestureEvent::ExitMode(mode)
                } else {
                    GestureEvent::None
                }
            }
            State::Active {
                mode, last_event, ..
            } => {
                if now.saturating_duration_since(last_event)
                    > Duration::from_millis(ACTIVE_SAFETY_TIMEOUT_MS)
                {
                    self.state = State::Idle;
                    GestureEvent::ExitMode(mode)
                } else {
                    GestureEvent::None
                }
            }
            _ => GestureEvent::None,
        }
    }

    /// Processes one touchpad frame containing currently pressed (tip=true) contacts.
    pub fn process_frame(
        &mut self,
        contacts: &[TouchContact],
        primary_value: u8,
        secondary_value: u8,
        now: Instant,
    ) -> GestureEvent {
        let value_for = |mode: GestureMode| match mode {
            GestureMode::Primary => primary_value,
            GestureMode::Secondary => secondary_value,
        };

        // Filter out palm/low-confidence contacts when evaluating gestures.
        let confident: Vec<&TouchContact> = contacts.iter().filter(|c| c.confidence).collect();

        // Any multi-finger gesture cancels immediately so normal scrolling/pinch never triggers.
        if confident.len() > 1 {
            return self.reset();
        }

        let single = confident.first().copied();

        match self.state.clone() {
            State::Idle => {
                if let Some(c) = single {
                    if self.in_zone(c.x, c.y, 0.0) {
                        self.state = State::FirstTapDown {
                            id: c.id,
                            start_x: c.x,
                            start_y: c.y,
                            start_time: now,
                            max_move: 0.0,
                        };
                    }
                }
                GestureEvent::None
            }

            State::FirstTapDown {
                id,
                start_x,
                start_y,
                start_time,
                mut max_move,
            } => match single {
                Some(c) if c.id == id => {
                    let d = Self::dist(c.x, c.y, start_x, start_y);
                    if d > max_move {
                        max_move = d;
                    }
                    let elapsed = now.saturating_duration_since(start_time);
                    if max_move > self.cfg.tap_max_move
                        || elapsed > Duration::from_millis(self.cfg.tap_max_duration_ms)
                    {
                        self.state = State::Idle;
                    } else {
                        self.state = State::FirstTapDown {
                            id,
                            start_x,
                            start_y,
                            start_time,
                            max_move,
                        };
                    }
                    GestureEvent::None
                }
                Some(_) => {
                    self.state = State::Idle;
                    GestureEvent::None
                }
                None => {
                    let elapsed = now.saturating_duration_since(start_time);
                    if max_move <= self.cfg.tap_max_move
                        && elapsed <= Duration::from_millis(self.cfg.tap_max_duration_ms)
                    {
                        self.state = State::FirstTapUp {
                            x: start_x,
                            y: start_y,
                            up_time: now,
                        };
                    } else {
                        self.state = State::Idle;
                    }
                    GestureEvent::None
                }
            },

            State::FirstTapUp { x, y, up_time } => {
                if now.saturating_duration_since(up_time)
                    > Duration::from_millis(self.cfg.double_tap_gap_ms)
                {
                    self.state = State::Idle;
                    if let Some(c) = single {
                        if self.in_zone(c.x, c.y, 0.0) {
                            self.state = State::FirstTapDown {
                                id: c.id,
                                start_x: c.x,
                                start_y: c.y,
                                start_time: now,
                                max_move: 0.0,
                            };
                        }
                    }
                    return GestureEvent::None;
                }

                if let Some(c) = single {
                    if self.in_zone(c.x, c.y, 0.03)
                        && Self::dist(c.x, c.y, x, y) <= self.cfg.double_tap_max_dist
                    {
                        if self.zone.enable_triple_tap {
                            self.state = State::SecondTapDown {
                                id: c.id,
                                start_x: c.x,
                                start_y: c.y,
                                start_time: now,
                                max_move: 0.0,
                            };
                            return GestureEvent::None;
                        } else {
                            return self.enter_active(
                                GestureMode::Primary,
                                c.id,
                                c.y,
                                primary_value,
                                now,
                            );
                        }
                    } else if self.in_zone(c.x, c.y, 0.0) {
                        self.state = State::FirstTapDown {
                            id: c.id,
                            start_x: c.x,
                            start_y: c.y,
                            start_time: now,
                            max_move: 0.0,
                        };
                    } else {
                        self.state = State::Idle;
                    }
                }
                GestureEvent::None
            }

            State::SecondTapDown {
                id,
                start_x,
                start_y,
                start_time,
                mut max_move,
            } => match single {
                Some(c) if c.id == id => {
                    let d = Self::dist(c.x, c.y, start_x, start_y);
                    if d > max_move {
                        max_move = d;
                    }
                    let dy = (c.y - start_y).abs();
                    let elapsed = now.saturating_duration_since(start_time);

                    // Started sliding vertically or held long enough -> commit immediately to Primary (brightness)!
                    if dy >= ACTIVE_DRAG_DEADZONE * 2.0
                        || elapsed > Duration::from_millis(self.cfg.tap_max_duration_ms)
                    {
                        let _ = self.enter_active(
                            GestureMode::Primary,
                            c.id,
                            start_y,
                            primary_value,
                            now,
                        );
                        // Immediately apply movement from start_y if user already slid vertically.
                        if dy >= ACTIVE_DRAG_DEADZONE {
                            let (min_v, max_v, scale) = self.zone.bounds(GestureMode::Primary);
                            let base = primary_value.clamp(min_v, max_v) as f32;
                            let next_f =
                                (base + (start_y - c.y) * scale).clamp(min_v as f32, max_v as f32);
                            let rounded = next_f.round() as u8;
                            self.state = State::Active {
                                mode: GestureMode::Primary,
                                id: c.id,
                                anchor_y: start_y,
                                last_y: c.y,
                                value_f: next_f,
                                last_sent: rounded,
                                moved: true,
                                last_event: now,
                            };
                            if rounded != primary_value.clamp(min_v, max_v) {
                                return GestureEvent::SetValue(GestureMode::Primary, rounded);
                            }
                        }
                        return GestureEvent::EnterMode(GestureMode::Primary);
                    }

                    self.state = State::SecondTapDown {
                        id,
                        start_x,
                        start_y,
                        start_time,
                        max_move,
                    };
                    GestureEvent::None
                }
                Some(_) => {
                    self.state = State::Idle;
                    GestureEvent::None
                }
                None => {
                    let elapsed = now.saturating_duration_since(start_time);
                    if max_move <= self.cfg.tap_max_move
                        && elapsed <= Duration::from_millis(self.cfg.tap_max_duration_ms)
                    {
                        self.state = State::SecondTapUp {
                            x: start_x,
                            y: start_y,
                            up_time: now,
                        };
                    } else {
                        self.state = State::Idle;
                    }
                    GestureEvent::None
                }
            },

            State::SecondTapUp { x, y, up_time } => {
                if now.saturating_duration_since(up_time)
                    > Duration::from_millis(self.cfg.double_tap_gap_ms)
                {
                    if let Some(c) = single {
                        if self.in_zone(c.x, c.y, 0.05) {
                            return self.enter_active(
                                GestureMode::Primary,
                                c.id,
                                c.y,
                                primary_value,
                                now,
                            );
                        } else {
                            self.state = State::Idle;
                            return GestureEvent::None;
                        }
                    }
                    self.state = State::Armed {
                        mode: GestureMode::Primary,
                        deadline: now + Duration::from_millis(self.cfg.reentry_grace_ms),
                    };
                    return GestureEvent::EnterMode(GestureMode::Primary);
                }

                if let Some(c) = single {
                    if self.in_zone(c.x, c.y, 0.03)
                        && Self::dist(c.x, c.y, x, y) <= self.cfg.double_tap_max_dist
                    {
                        // Triple-tap! Enter Secondary (speaker volume) mode.
                        return self.enter_active(
                            GestureMode::Secondary,
                            c.id,
                            c.y,
                            secondary_value,
                            now,
                        );
                    } else {
                        self.state = State::Idle;
                    }
                }
                GestureEvent::None
            }

            State::Active {
                mode,
                id,
                anchor_y,
                last_y,
                mut value_f,
                mut last_sent,
                mut moved,
                last_event: _,
            } => match single {
                Some(c) if c.id == id => {
                    let (min_v, max_v, scale) = self.zone.bounds(mode);
                    if !moved && (c.y - anchor_y).abs() >= ACTIVE_DRAG_DEADZONE {
                        moved = true;
                        let dy = anchor_y - c.y;
                        value_f = (value_f + dy * scale).clamp(min_v as f32, max_v as f32);
                    } else if moved {
                        let dy = last_y - c.y;
                        value_f = (value_f + dy * scale).clamp(min_v as f32, max_v as f32);
                    }

                    self.state = State::Active {
                        mode,
                        id,
                        anchor_y,
                        last_y: c.y,
                        value_f,
                        last_sent,
                        moved,
                        last_event: now,
                    };

                    if moved {
                        let rounded = value_f.round().clamp(min_v as f32, max_v as f32) as u8;
                        if rounded != last_sent {
                            last_sent = rounded;
                            self.state = State::Active {
                                mode,
                                id,
                                anchor_y,
                                last_y: c.y,
                                value_f,
                                last_sent,
                                moved,
                                last_event: now,
                            };
                            return GestureEvent::SetValue(mode, rounded);
                        }
                    }
                    GestureEvent::None
                }
                Some(_) | None => {
                    let grace = if moved {
                        self.cfg.post_adjust_grace_ms
                    } else {
                        self.cfg.reentry_grace_ms
                    };
                    self.state = State::Armed {
                        mode,
                        deadline: now + Duration::from_millis(grace),
                    };
                    GestureEvent::None
                }
            },

            State::Armed { mode, deadline } => {
                if now >= deadline {
                    self.state = State::Idle;
                    return GestureEvent::ExitMode(mode);
                }
                if let Some(c) = single {
                    if self.in_zone(c.x, c.y, 0.05) {
                        return self.enter_active(mode, c.id, c.y, value_for(mode), now);
                    } else {
                        self.state = State::Idle;
                        return GestureEvent::ExitMode(mode);
                    }
                }
                GestureEvent::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap_contact(id: u32, x: f32, y: f32) -> [TouchContact; 1] {
        [TouchContact {
            id,
            x,
            y,
            confidence: true,
        }]
    }

    #[test]
    fn double_tap_and_slide_up_increases_brightness() {
        let cfg = Config::default();
        let zone = ZoneSpec::right_screen_and_volume(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        // 1st tap on right-middle edge (within 0.5 in)
        assert_eq!(
            d.process_frame(&tap_contact(1, 0.95, 0.50), 50, 40, t0),
            GestureEvent::None
        );
        assert_eq!(
            d.process_frame(&[], 50, 40, t0 + Duration::from_millis(80)),
            GestureEvent::None
        );

        // 2nd tap down (waiting to distinguish hold/slide vs lift for triple-tap)
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.95, 0.50), 50, 40, t0 + Duration::from_millis(180)),
            GestureEvent::None
        );

        // Slide finger UP on 2nd tap (Y: 0.50 -> 0.30 => +32 => 82% brightness!)
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.95, 0.30), 50, 40, t0 + Duration::from_millis(240)),
            GestureEvent::SetValue(GestureMode::Primary, 82)
        );
        assert!(d.is_actively_adjusting());

        // Slide finger DOWN (Y: 0.30 -> 0.50 => 50%)
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.95, 0.50), 82, 40, t0 + Duration::from_millis(320)),
            GestureEvent::SetValue(GestureMode::Primary, 50)
        );

        // Lift finger -> Armed, then expires -> ExitMode
        assert_eq!(
            d.process_frame(&[], 50, 40, t0 + Duration::from_millis(400)),
            GestureEvent::None
        );
        assert_eq!(
            d.tick(t0 + Duration::from_millis(1200), 50),
            GestureEvent::ExitMode(GestureMode::Primary)
        );
    }

    #[test]
    fn triple_tap_right_edge_controls_speaker_volume() {
        let cfg = Config::default();
        let zone = ZoneSpec::right_screen_and_volume(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        // Tap 1
        d.process_frame(&tap_contact(1, 0.95, 0.50), 50, 40, t0);
        d.process_frame(&[], 50, 40, t0 + Duration::from_millis(60));
        // Tap 2
        d.process_frame(&tap_contact(2, 0.95, 0.50), 50, 40, t0 + Duration::from_millis(130));
        assert_eq!(
            d.process_frame(&[], 50, 40, t0 + Duration::from_millis(190)),
            GestureEvent::None
        );
        // Tap 3 -> enters Secondary (speaker volume) mode!
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.50), 50, 40, t0 + Duration::from_millis(260)),
            GestureEvent::EnterMode(GestureMode::Secondary)
        );
        // Slide up: 0.50 -> 0.30 (+32 => 72% volume!)
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.30), 50, 40, t0 + Duration::from_millis(320)),
            GestureEvent::SetValue(GestureMode::Secondary, 72)
        );
        // Slide down: 0.30 -> 0.55 (-40 => 32% volume!)
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.55), 50, 72, t0 + Duration::from_millis(400)),
            GestureEvent::SetValue(GestureMode::Secondary, 32)
        );
    }

    #[test]
    fn double_tap_lift_without_third_tap_arms_brightness() {
        let cfg = Config::default();
        let zone = ZoneSpec::right_screen_and_volume(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        d.process_frame(&tap_contact(1, 0.95, 0.50), 40, 60, t0);
        d.process_frame(&[], 40, 60, t0 + Duration::from_millis(70));
        d.process_frame(&tap_contact(2, 0.96, 0.51), 40, 60, t0 + Duration::from_millis(150));
        d.process_frame(&[], 40, 60, t0 + Duration::from_millis(220));

        // Gap expires with no 3rd tap -> enters Primary Armed
        assert_eq!(
            d.tick(t0 + Duration::from_millis(700), 40),
            GestureEvent::EnterMode(GestureMode::Primary)
        );
        assert!(d.is_in_mode());

        // Touch back down and slide up -> brightness!
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.55), 40, 60, t0 + Duration::from_millis(850)),
            GestureEvent::EnterMode(GestureMode::Primary)
        );
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.45), 40, 60, t0 + Duration::from_millis(920)),
            GestureEvent::SetValue(GestureMode::Primary, 56)
        );
    }

    #[test]
    fn double_tap_left_edge_controls_keyboard_backlight_levels() {
        let cfg = Config::default();
        let zone = ZoneSpec::left_keyboard(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        d.process_frame(&tap_contact(1, 0.05, 0.50), 0, 0, t0);
        d.process_frame(&[], 0, 0, t0 + Duration::from_millis(80));
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.05, 0.50), 0, 0, t0 + Duration::from_millis(180)),
            GestureEvent::EnterMode(GestureMode::Primary)
        );
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.05, 0.32), 0, 0, t0 + Duration::from_millis(250)),
            GestureEvent::SetValue(GestureMode::Primary, 1)
        );
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.05, 0.14), 1, 0, t0 + Duration::from_millis(330)),
            GestureEvent::SetValue(GestureMode::Primary, 2)
        );
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.05, 0.49), 2, 0, t0 + Duration::from_millis(430)),
            GestureEvent::SetValue(GestureMode::Primary, 0)
        );
    }

    #[test]
    fn double_tap_outside_zone_is_ignored() {
        let cfg = Config::default();
        let zone = ZoneSpec::right_screen_and_volume(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        // Center of trackpad (x=0.50)
        d.process_frame(&tap_contact(1, 0.50, 0.50), 50, 50, t0);
        d.process_frame(&[], 50, 50, t0 + Duration::from_millis(80));
        assert_eq!(
            d.process_frame(&tap_contact(2, 0.50, 0.50), 50, 50, t0 + Duration::from_millis(180)),
            GestureEvent::None
        );

        // 0.80 (~0.94 in from right edge) should be ignored
        d.process_frame(&tap_contact(5, 0.80, 0.50), 50, 50, t0 + Duration::from_millis(1000));
        d.process_frame(&[], 50, 50, t0 + Duration::from_millis(1080));
        assert_eq!(
            d.process_frame(&tap_contact(6, 0.80, 0.50), 50, 50, t0 + Duration::from_millis(1180)),
            GestureEvent::None
        );
    }

    #[test]
    fn two_finger_touch_cancels_mode() {
        let cfg = Config::default();
        let zone = ZoneSpec::right_screen_and_volume(&cfg);
        let mut d = GestureDetector::new(cfg, zone);
        let t0 = Instant::now();

        // Triple-tap into volume mode
        d.process_frame(&tap_contact(1, 0.95, 0.50), 50, 50, t0);
        d.process_frame(&[], 50, 50, t0 + Duration::from_millis(60));
        d.process_frame(&tap_contact(2, 0.95, 0.50), 50, 50, t0 + Duration::from_millis(120));
        d.process_frame(&[], 50, 50, t0 + Duration::from_millis(180));
        assert_eq!(
            d.process_frame(&tap_contact(3, 0.95, 0.50), 50, 50, t0 + Duration::from_millis(240)),
            GestureEvent::EnterMode(GestureMode::Secondary)
        );

        let two = [
            TouchContact { id: 3, x: 0.95, y: 0.50, confidence: true },
            TouchContact { id: 4, x: 0.85, y: 0.50, confidence: true },
        ];
        assert_eq!(
            d.process_frame(&two, 50, 50, t0 + Duration::from_millis(300)),
            GestureEvent::ExitMode(GestureMode::Secondary)
        );
        assert!(!d.is_in_mode());
    }
}
