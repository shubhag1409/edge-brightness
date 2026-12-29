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
pub enum GestureEvent {
    None,
    /// Entered brightness adjustment mode (display OSD at current brightness).
    EnterMode,
    /// User slid finger up/down to a new target brightness percentage.
    SetBrightness(u8),
    /// Exited brightness adjustment mode (fade out OSD, unlock cursor).
    ExitMode,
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
    Active {
        id: u32,
        anchor_y: f32,
        last_y: f32,
        brightness_f: f32,
        last_sent: u8,
        moved: bool,
        last_event: Instant,
    },
    Armed {
        deadline: Instant,
    },
}

const ACTIVE_DRAG_DEADZONE: f32 = 0.008;
const ACTIVE_SAFETY_TIMEOUT_MS: u64 = 2500;

pub struct GestureDetector {
    cfg: Config,
    state: State,
}

impl GestureDetector {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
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
        let was_in_mode = self.is_in_mode();
        self.state = State::Idle;
        if was_in_mode {
            GestureEvent::ExitMode
        } else {
            GestureEvent::None
        }
    }

    fn in_zone(&self, x: f32, y: f32, margin: f32) -> bool {
        x >= (self.cfg.zone_x_min - margin).max(0.0)
            && y >= (self.cfg.zone_y_min - margin).max(0.0)
            && y <= (self.cfg.zone_y_max + margin).min(1.0)
    }

    #[inline]
    fn dist(x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
        let dx = x1 - x2;
        let dy = y1 - y2;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn tick(&mut self, now: Instant) -> GestureEvent {
        match &self.state {
            State::FirstTapUp { up_time, .. } => {
                if now.saturating_duration_since(*up_time)
                    > Duration::from_millis(self.cfg.double_tap_gap_ms)
                {
                    self.state = State::Idle;
                }
                GestureEvent::None
            }
            State::Armed { deadline } => {
                if now >= *deadline {
                    self.state = State::Idle;
                    GestureEvent::ExitMode
                } else {
                    GestureEvent::None
                }
            }
            State::Active { last_event, .. } => {
                if now.saturating_duration_since(*last_event)
                    > Duration::from_millis(ACTIVE_SAFETY_TIMEOUT_MS)
                {
                    self.state = State::Idle;
                    GestureEvent::ExitMode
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
        current_brightness: u8,
        now: Instant,
    ) -> GestureEvent {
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
                    // Finger ID swapped unexpectedly; reset.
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
                        let clamped = current_brightness
                            .clamp(self.cfg.min_brightness, self.cfg.max_brightness);
                        self.state = State::Active {
                            id: c.id,
                            anchor_y: c.y,
                            last_y: c.y,
                            brightness_f: clamped as f32,
                            last_sent: clamped,
                            moved: false,
                            last_event: now,
                        };
                        return GestureEvent::EnterMode;
                    } else if self.in_zone(c.x, c.y, 0.0) {
                        // Second tap landed inside the zone, just too far away: treat as a new 1st tap.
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

            State::Active {
                id,
                anchor_y,
                last_y,
                mut brightness_f,
                mut last_sent,
                mut moved,
                last_event: _,
            } => match single {
                Some(c) if c.id == id => {
                    if !moved && (c.y - anchor_y).abs() >= ACTIVE_DRAG_DEADZONE {
                        moved = true;
                        // Re-base delta from anchor_y so initial movement feels smooth with no jump.
                        let dy = anchor_y - c.y;
                        brightness_f = (brightness_f + dy * 100.0 * self.cfg.sensitivity)
                            .clamp(self.cfg.min_brightness as f32, self.cfg.max_brightness as f32);
                    } else if moved {
                        // Moving finger UP decreases normalized Y -> positive dy increases brightness.
                        let dy = last_y - c.y;
                        brightness_f = (brightness_f + dy * 100.0 * self.cfg.sensitivity)
                            .clamp(self.cfg.min_brightness as f32, self.cfg.max_brightness as f32);
                    }

                    self.state = State::Active {
                        id,
                        anchor_y,
                        last_y: c.y,
                        brightness_f,
                        last_sent,
                        moved,
                        last_event: now,
                    };

                    if moved {
                        let rounded = brightness_f
                            .round()
                            .clamp(self.cfg.min_brightness as f32, self.cfg.max_brightness as f32)
                            as u8;
                        if rounded != last_sent {
                            last_sent = rounded;
                            self.state = State::Active {
                                id,
                                anchor_y,
                                last_y: c.y,
                                brightness_f,
                                last_sent,
                                moved,
                                last_event: now,
                            };
                            return GestureEvent::SetBrightness(rounded);
                        }
                    }
                    GestureEvent::None
                }
                Some(_) => {
                    // Finger lifted/replaced; transition briefly to Armed.
                    let grace = if moved {
                        self.cfg.post_adjust_grace_ms
                    } else {
                        self.cfg.reentry_grace_ms
                    };
                    self.state = State::Armed {
                        deadline: now + Duration::from_millis(grace),
                    };
                    GestureEvent::None
                }
                None => {
                    let grace = if moved {
                        self.cfg.post_adjust_grace_ms
                    } else {
                        self.cfg.reentry_grace_ms
                    };
                    self.state = State::Armed {
                        deadline: now + Duration::from_millis(grace),
                    };
                    GestureEvent::None
                }
            },

            State::Armed { deadline } => {
                if now >= deadline {
                    self.state = State::Idle;
                    return GestureEvent::ExitMode;
                }
                if let Some(c) = single {
                    if self.in_zone(c.x, c.y, 0.05) {
                        // Allow sliding anywhere along the right edge once armed.
                        let clamped = current_brightness
                            .clamp(self.cfg.min_brightness, self.cfg.max_brightness);
                        self.state = State::Active {
                            id: c.id,
                            anchor_y: c.y,
                            last_y: c.y,
                            brightness_f: clamped as f32,
                            last_sent: clamped,
                            moved: false,
                            last_event: now,
                        };
                        return GestureEvent::EnterMode;
                    } else if c.x < (self.cfg.zone_x_min - 0.05) {
                        // Touched main area of trackpad: immediately resume normal use.
                        self.state = State::Idle;
                        return GestureEvent::ExitMode;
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
        let mut d = GestureDetector::new(Config::default());
        let t0 = Instant::now();

        // 1st tap on right-middle edge
        assert_eq!(
            d.process_frame(&tap_contact(1, 0.90, 0.50), 50, t0),
            GestureEvent::None
        );
        assert_eq!(
            d.process_frame(&[], 50, t0 + Duration::from_millis(80)),
            GestureEvent::None
        );

        // 2nd tap enters mode
        assert_eq!(
            d.process_frame(
                &tap_contact(2, 0.90, 0.50),
                50,
                t0 + Duration::from_millis(180)
            ),
            GestureEvent::EnterMode
        );
        assert!(d.is_actively_adjusting());

        // Slide finger UP (Y decreases from 0.50 to 0.30 -> +0.20 * 100 * 1.6 = +32 -> 82%)
        let ev = d.process_frame(
            &tap_contact(2, 0.90, 0.30),
            50,
            t0 + Duration::from_millis(240),
        );
        assert_eq!(ev, GestureEvent::SetBrightness(82));

        // Slide finger DOWN (Y increases from 0.30 to 0.50 -> -32 -> 50%)
        let ev = d.process_frame(
            &tap_contact(2, 0.90, 0.50),
            82,
            t0 + Duration::from_millis(320),
        );
        assert_eq!(ev, GestureEvent::SetBrightness(50));

        // Lift finger -> Armed, then expires -> ExitMode
        assert_eq!(
            d.process_frame(&[], 50, t0 + Duration::from_millis(400)),
            GestureEvent::None
        );
        assert!(d.is_in_mode());
        assert!(!d.is_actively_adjusting());
        assert_eq!(
            d.tick(t0 + Duration::from_millis(1200)),
            GestureEvent::ExitMode
        );
        assert!(!d.is_in_mode());
    }

    #[test]
    fn double_tap_lift_then_re_touch_slide_works() {
        let mut d = GestureDetector::new(Config::default());
        let t0 = Instant::now();

        d.process_frame(&tap_contact(1, 0.90, 0.50), 40, t0);
        d.process_frame(&[], 40, t0 + Duration::from_millis(70));
        assert_eq!(
            d.process_frame(
                &tap_contact(2, 0.91, 0.51),
                40,
                t0 + Duration::from_millis(160)
            ),
            GestureEvent::EnterMode
        );
        // Lift quickly without moving
        d.process_frame(&[], 40, t0 + Duration::from_millis(220));
        assert!(d.is_in_mode());

        // Touch back down within reentry_grace_ms (1200ms) and slide up
        assert_eq!(
            d.process_frame(
                &tap_contact(3, 0.90, 0.55),
                40,
                t0 + Duration::from_millis(500)
            ),
            GestureEvent::EnterMode
        );
        assert_eq!(
            d.process_frame(
                &tap_contact(3, 0.90, 0.45),
                40,
                t0 + Duration::from_millis(560)
            ),
            GestureEvent::SetBrightness(56)
        );
    }

    #[test]
    fn double_tap_outside_zone_is_ignored() {
        let mut d = GestureDetector::new(Config::default());
        let t0 = Instant::now();

        // Center of trackpad (x=0.50)
        d.process_frame(&tap_contact(1, 0.50, 0.50), 50, t0);
        d.process_frame(&[], 50, t0 + Duration::from_millis(80));
        assert_eq!(
            d.process_frame(
                &tap_contact(2, 0.50, 0.50),
                50,
                t0 + Duration::from_millis(180)
            ),
            GestureEvent::None
        );

        // Top-right corner (y=0.05)
        d.process_frame(&tap_contact(3, 0.95, 0.05), 50, t0 + Duration::from_millis(500));
        d.process_frame(&[], 50, t0 + Duration::from_millis(580));
        assert_eq!(
            d.process_frame(
                &tap_contact(4, 0.95, 0.05),
                50,
                t0 + Duration::from_millis(680)
            ),
            GestureEvent::None
        );
    }

    #[test]
    fn two_finger_touch_cancels_mode() {
        let mut d = GestureDetector::new(Config::default());
        let t0 = Instant::now();

        d.process_frame(&tap_contact(1, 0.90, 0.50), 50, t0);
        d.process_frame(&[], 50, t0 + Duration::from_millis(80));
        assert_eq!(
            d.process_frame(
                &tap_contact(2, 0.90, 0.50),
                50,
                t0 + Duration::from_millis(180)
            ),
            GestureEvent::EnterMode
        );

        let two = [
            TouchContact {
                id: 2,
                x: 0.90,
                y: 0.50,
                confidence: true,
            },
            TouchContact {
                id: 3,
                x: 0.85,
                y: 0.50,
                confidence: true,
            },
        ];
        assert_eq!(
            d.process_frame(&two, 50, t0 + Duration::from_millis(240)),
            GestureEvent::ExitMode
        );
        assert!(!d.is_in_mode());
    }
}
