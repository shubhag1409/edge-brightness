use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    /// Minimum normalized X coordinate (0.0 = left edge, 1.0 = right edge) for the activation zone.
    pub zone_x_min: f32,
    /// Minimum normalized Y coordinate (0.0 = top edge, 1.0 = bottom edge) for the activation zone.
    pub zone_y_min: f32,
    /// Maximum normalized Y coordinate for the activation zone.
    pub zone_y_max: f32,
    /// Maximum duration (ms) for a tap to count.
    pub tap_max_duration_ms: u64,
    /// Maximum normalized finger travel allowed during a tap.
    pub tap_max_move: f32,
    /// Maximum time (ms) between 1st tap lift and 2nd tap down.
    pub double_tap_gap_ms: u64,
    /// Maximum normalized distance between the 1st and 2nd tap.
    pub double_tap_max_dist: f32,
    /// Grace window (ms) to start sliding if the user lifts after the 2nd tap without sliding yet.
    pub reentry_grace_ms: u64,
    /// Grace window (ms) after sliding and lifting so the user can reposition and continue adjusting.
    pub post_adjust_grace_ms: u64,
    /// Brightness sensitivity: fraction of full trackpad height -> 100% range multiplier.
    pub sensitivity: f32,
    /// Minimum brightness percentage (1..=100) so the screen never accidentally goes completely black.
    pub min_brightness: u8,
    /// Maximum brightness percentage.
    pub max_brightness: u8,
    /// Lock mouse cursor movement while actively dragging brightness.
    pub lock_cursor: bool,
    /// Show the translucent floating pill HUD on the right edge of the screen.
    pub show_osd: bool,
    /// Show the sun icon in the Windows system tray.
    pub show_tray: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            zone_x_min: 0.78,
            zone_y_min: 0.20,
            zone_y_max: 0.80,
            tap_max_duration_ms: 280,
            tap_max_move: 0.08,
            double_tap_gap_ms: 420,
            double_tap_max_dist: 0.14,
            reentry_grace_ms: 1200,
            post_adjust_grace_ms: 500,
            sensitivity: 1.6,
            min_brightness: 1,
            max_brightness: 100,
            lock_cursor: true,
            show_osd: false,
            show_tray: false,
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            PathBuf::from(appdata).join("edge-brightness").join("config.ini")
        } else {
            PathBuf::from("config.ini")
        }
    }

    pub fn load() -> Self {
        let mut cfg = Self::default();
        let path = Self::config_path();
        if let Ok(contents) = fs::read_to_string(&path) {
            cfg.apply_str(&contents);
        } else {
            let _ = cfg.save();
        }
        cfg.sanitize();
        cfg
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = format!(
            "# Edge Brightness Configuration\n\
             # Restart the app after editing this file.\n\
             \n\
             # Activation zone on the trackpad (normalized 0.0..1.0; Y=0 is top, X=1 is right)\n\
             zone_x_min={}\n\
             zone_y_min={}\n\
             zone_y_max={}\n\
             \n\
             # Double-tap timing & tolerance\n\
             tap_max_duration_ms={}\n\
             tap_max_move={}\n\
             double_tap_gap_ms={}\n\
             double_tap_max_dist={}\n\
             reentry_grace_ms={}\n\
             post_adjust_grace_ms={}\n\
             \n\
             # Brightness adjustment feel\n\
             sensitivity={}\n\
             min_brightness={}\n\
             max_brightness={}\n\
             \n\
             # Behavior\n\
             lock_cursor={}\n\
             show_osd={}\n\
             show_tray={}\n",
            self.zone_x_min,
            self.zone_y_min,
            self.zone_y_max,
            self.tap_max_duration_ms,
            self.tap_max_move,
            self.double_tap_gap_ms,
            self.double_tap_max_dist,
            self.reentry_grace_ms,
            self.post_adjust_grace_ms,
            self.sensitivity,
            self.min_brightness,
            self.max_brightness,
            self.lock_cursor,
            self.show_osd,
            self.show_tray,
        );
        fs::write(path, content)
    }

    fn apply_str(&mut self, s: &str) {
        for raw_line in s.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "zone_x_min" => {
                    if let Ok(x) = val.parse() {
                        self.zone_x_min = x;
                    }
                }
                "zone_y_min" => {
                    if let Ok(x) = val.parse() {
                        self.zone_y_min = x;
                    }
                }
                "zone_y_max" => {
                    if let Ok(x) = val.parse() {
                        self.zone_y_max = x;
                    }
                }
                "tap_max_duration_ms" => {
                    if let Ok(x) = val.parse() {
                        self.tap_max_duration_ms = x;
                    }
                }
                "tap_max_move" => {
                    if let Ok(x) = val.parse() {
                        self.tap_max_move = x;
                    }
                }
                "double_tap_gap_ms" => {
                    if let Ok(x) = val.parse() {
                        self.double_tap_gap_ms = x;
                    }
                }
                "double_tap_max_dist" => {
                    if let Ok(x) = val.parse() {
                        self.double_tap_max_dist = x;
                    }
                }
                "reentry_grace_ms" => {
                    if let Ok(x) = val.parse() {
                        self.reentry_grace_ms = x;
                    }
                }
                "post_adjust_grace_ms" => {
                    if let Ok(x) = val.parse() {
                        self.post_adjust_grace_ms = x;
                    }
                }
                "sensitivity" => {
                    if let Ok(x) = val.parse() {
                        self.sensitivity = x;
                    }
                }
                "min_brightness" => {
                    if let Ok(x) = val.parse() {
                        self.min_brightness = x;
                    }
                }
                "max_brightness" => {
                    if let Ok(x) = val.parse() {
                        self.max_brightness = x;
                    }
                }
                "lock_cursor" => {
                    if let Ok(x) = val.parse() {
                        self.lock_cursor = x;
                    }
                }
                "show_osd" => {
                    if let Ok(x) = val.parse() {
                        self.show_osd = x;
                    }
                }
                "show_tray" => {
                    if let Ok(x) = val.parse() {
                        self.show_tray = x;
                    }
                }
                _ => {}
            }
        }
    }

    fn sanitize(&mut self) {
        self.zone_x_min = self.zone_x_min.clamp(0.4, 0.98);
        self.zone_y_min = self.zone_y_min.clamp(0.0, 0.8);
        self.zone_y_max = self.zone_y_max.clamp(self.zone_y_min + 0.1, 1.0);
        self.sensitivity = self.sensitivity.clamp(0.2, 6.0);
        self.min_brightness = self.min_brightness.min(99);
        self.max_brightness = self.max_brightness.clamp(self.min_brightness + 1, 100);
    }
}
