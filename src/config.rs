//! Settings file (`lyrica.toml`), small persistent state and per-song offsets.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Writes the settings file with comments, from values.
impl Config {
    /// Colour of the sung text right now (mood blend or plain).
    pub fn sung_color(&self, mood: f32) -> [f32; 3] {
        let c = &self.colors;
        if !c.mood {
            return parse_color(&c.plain, [1.0; 3]);
        }
        let calm = parse_color(&c.calm, [0.86, 0.92, 1.0]);
        let hot = parse_color(&c.energetic, [1.0, 0.92, 0.8]);
        let t = mood.clamp(0.0, 1.0);
        [calm[0] + (hot[0] - calm[0]) * t, calm[1] + (hot[1] - calm[1]) * t, calm[2] + (hot[2] - calm[2]) * t]
    }

    /// Everything the renderer needs to draw one sentence in these settings.
    pub fn text_style(&self, sung: [f32; 3]) -> crate::gfx::Style {
        let c = &self.colors;
        let up = if c.upcoming.trim().is_empty() { sung } else { parse_color(&c.upcoming, sung) };
        let next = if c.next.trim().is_empty() { up } else { parse_color(&c.next, up) };
        crate::gfx::Style {
            tint: sung,
            upcoming: up,
            dim: self.dim_opacity,
            shadow: self.shadow && c.shadow_alpha > 0.01,
            shadow_rgba: { let s = parse_color(&c.shadow, [0.0; 3]); [s[0], s[1], s[2], c.shadow_alpha] },
            outline: self.outline && c.outline_alpha > 0.01,
            outline_rgba: { let o = parse_color(&c.outline, [0.0; 3]); [o[0], o[1], o[2], c.outline_alpha] },
            next_rgba: [next[0], next[1], next[2], c.next_opacity],
        }
    }

    /// Colour for the title card.
    pub fn title_color(&self, sung: [f32; 3]) -> [f32; 3] {
        let t = &self.colors.title;
        if t.trim().is_empty() { sung } else { parse_color(t, sung) }
    }
}

/// Display styles, in the order the settings window offers them.
pub const STYLES: &[&str] = &["verlauf", "schreibmaschine", "einfliegen", "welle", "ganz"];

pub fn render(c: &Config) -> String {
    let players = c.players.iter().map(|p| format!("{p:?}")).collect::<Vec<_>>().join(", ");
    format!(
        r##"# Lyrica – Einstellungen
# Änderungen werden beim Speichern sofort übernommen.

# Schrift (systemeigene Schriftfamilie) und Stärke (100–900)
font = {font:?}
font_weight = {weight}

# Grundgröße als Anteil der Bildschirmhöhe (0.032 = 3,2 %)
size = {size}

# Maximale Satzbreite als Anteil der Bildschirmbreite
max_width = {max_width}

# Deckkraft des noch nicht gesungenen Teils (0–1)
dim_opacity = {dim}

# Vorlauf: so viele Millisekunden vor dem Gesang erscheint der Satz
lead_ms = {lead}

# Obergrenze Bilder pro Sekunde während Animationen
max_fps = {fps}

# false = Zeichnen per CPU (Standard: weniger RAM, keine GPU-Last fürs Spiel)
# true  = Zeichnen per Grafikkarte
gpu = {gpu}

# 0 = folgt dem Monitor des aktiven Fensters, 1, 2, … = fester Monitor
monitor = {monitor}

# Pulsieren zum Beat und Stimmungsfarbe
pulse_and_color = {pulse}

# Anzeigestil: "verlauf", "schreibmaschine", "einfliegen", "welle", "ganz"
style = {style:?}
# Nächste Zeile klein darunter
next_line = {next_line}
# Titel und Künstler beim Songstart, Position: "zufall", "mitte", "oben"
show_title = {show_title}
title_position = {title_position:?}

# Schatten und Kontur für Lesbarkeit
shadow = {shadow}
outline = {outline}

# Player, auf die Lyrica reagiert (Teil der App-Kennung, ohne Groß/Klein)
players = [{players}]

# Experimentell: Timing automatisch am hörbaren Gesang ausrichten
auto_sync = {auto_sync}

# Automatisch nach neuen Versionen suchen (GitHub)
auto_update = {auto_update}

[zones]
# Rand ringsum (Anteil)
margin = {margin}
# Gesperrte Mitte (Fadenkreuz), Breite und Höhe als Anteil
center_width = {cw}
center_height = {chh}
# Gesperrter unterer Bereich (Hotbar, Chat, Taskleiste)
bottom = {bottom}
# Mindestabstand zum vorherigen Satz (Anteil der Bildschirmdiagonale)
min_distance = {mind}
# Eigene Sperrflächen (Anteile des Bildschirms: x, y, Breite, Höhe)
areas = [{areas}]

[colors]
# Stimmungsfarben: ruhig und energisch
calm = {calm:?}
energetic = {energetic:?}
# Ohne Stimmungsfarbe
plain = {plain:?}
# Gesungener Text folgt der Stimmung (ruhig/energisch), sonst „plain“
mood = {mood}
# Kommender Text, nächste Zeile, Titel ("" = automatisch)
upcoming = {upcoming:?}
next = {next:?}
title = {title:?}
# Kontur und Schatten: Farbe und Stärke (0–1)
outline = {ocol:?}
outline_alpha = {oa}
shadow = {scol:?}
shadow_alpha = {sa}
# Glühen (0 = aus, 1 = normal, 2 = stark) und Deckkraft der nächsten Zeile
glow = {glow}
next_opacity = {no}
"##,
        font = c.font,
        weight = c.font_weight,
        size = r3(c.size as f64),
        max_width = r3(c.max_width as f64),
        dim = r3(c.dim_opacity as f64),
        lead = c.lead_ms,
        fps = c.max_fps,
        gpu = c.gpu,
        monitor = c.monitor,
        pulse = c.pulse_and_color,
        style = c.style,
        next_line = c.next_line,
        show_title = c.show_title,
        title_position = c.title_position,
        shadow = c.shadow,
        outline = c.outline,
        players = players,
        auto_sync = c.auto_sync,
        auto_update = c.auto_update,
        margin = r3(c.zones.margin as f64),
        cw = r3(c.zones.center_width as f64),
        chh = r3(c.zones.center_height as f64),
        bottom = r3(c.zones.bottom as f64),
        mind = r3(c.zones.min_distance as f64),
        areas = c
            .zones
            .areas
            .iter()
            .map(|a| format!("
    {{ x = {}, y = {}, w = {}, h = {} }}", r3(a.x as f64), r3(a.y as f64), r3(a.w as f64), r3(a.h as f64)))
            .collect::<Vec<_>>()
            .join(",")
            + if c.zones.areas.is_empty() { "" } else { ",
" },
        calm = c.colors.calm,
        energetic = c.colors.energetic,
        plain = c.colors.plain,
        ocol = c.colors.outline,
        mood = c.colors.mood,
        upcoming = c.colors.upcoming,
        next = c.colors.next,
        title = c.colors.title,
        oa = r3(c.colors.outline_alpha as f64),
        scol = c.colors.shadow,
        sa = r3(c.colors.shadow_alpha as f64),
        glow = r3(c.colors.glow as f64),
        no = r3(c.colors.next_opacity as f64),
    ) + &render_profiles(c)
}

fn render_profiles(c: &Config) -> String {
    if c.profiles.is_empty() {
        return "\n# Profile pro Programm entstehen im Einstellungsfenster (Reiter „Programme“).\n".to_string();
    }
    #[derive(Serialize)]
    struct P<'a> {
        profiles: &'a [Profile],
    }
    let body = toml::to_string(&P { profiles: &c.profiles }).unwrap_or_default();
    format!("\n# Profile pro Programm: app = Prozessname oder Teil des Fenstertitels\n{body}")
}

/// Round to 3 decimals and always print as a float (TOML needs `1.0`, not `1`).
fn r3(v: f64) -> String {
    let r = (v * 1000.0).round() / 1000.0;
    let s = format!("{r}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

/// Writes the settings file and returns the text written (to recognise our own change later).
pub fn save(c: &Config) -> String {
    let text = render(c);
    let _ = std::fs::write(config_path(), &text);
    text
}



#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font: String,
    pub font_weight: u32,
    pub size: f32,
    pub max_width: f32,
    pub dim_opacity: f32,
    pub lead_ms: i64,
    pub max_fps: u32,
    pub gpu: bool,
    pub monitor: u32,
    pub pulse_and_color: bool,
    /// Anzeigestil: verlauf, schreibmaschine, einfliegen, welle, ganz
    pub style: String,
    /// Next lyric line small below the current one.
    pub next_line: bool,
    /// Title and artist for a moment when a song starts.
    pub show_title: bool,
    /// Where the title card goes: zufall, mitte, oben
    pub title_position: String,
    pub shadow: bool,
    pub outline: bool,
    pub players: Vec<String>,
    /// Experimental: shift lyrics to where singing is heard.
    pub auto_sync: bool,
    /// Look for new versions on GitHub.
    pub auto_update: bool,
    pub zones: Zones,
    pub colors: Colors,
    pub profiles: Vec<Profile>,
}

/// Per-program settings. `app` matches the process name (without .exe) or a part of the window title.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Profile {
    pub app: String,
    /// Show no lyrics while this program is in front.
    pub hide: bool,
    /// Own look/position for this program; None = general settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<ProfileSettings>,
    // v1.2 single overrides, folded into `settings` when loading.
    #[serde(skip_serializing)]
    pub size: Option<f32>,
    #[serde(skip_serializing)]
    pub center: Option<f32>,
    #[serde(skip_serializing)]
    pub bottom: Option<f32>,
}

/// Everything from the Aussehen / Bewegung / Position tabs.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ProfileSettings {
    pub font: String,
    pub font_weight: u32,
    pub size: f32,
    pub max_width: f32,
    pub dim_opacity: f32,
    pub lead_ms: i64,
    pub max_fps: u32,
    pub monitor: u32,
    pub pulse_and_color: bool,
    pub style: String,
    pub next_line: bool,
    pub show_title: bool,
    pub title_position: String,
    pub shadow: bool,
    pub outline: bool,
    pub zones: Zones,
    pub colors: Colors,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        ProfileSettings::from_config(&Config::default())
    }
}

impl ProfileSettings {
    pub fn from_config(c: &Config) -> Self {
        ProfileSettings {
            font: c.font.clone(),
            font_weight: c.font_weight,
            size: c.size,
            max_width: c.max_width,
            dim_opacity: c.dim_opacity,
            lead_ms: c.lead_ms,
            max_fps: c.max_fps,
            monitor: c.monitor,
            pulse_and_color: c.pulse_and_color,
            style: c.style.clone(),
            next_line: c.next_line,
            show_title: c.show_title,
            title_position: c.title_position.clone(),
            shadow: c.shadow,
            outline: c.outline,
            zones: c.zones.clone(),
            colors: c.colors.clone(),
        }
    }

    pub fn apply(&self, c: &mut Config) {
        c.font = self.font.clone();
        c.font_weight = self.font_weight;
        c.size = self.size;
        c.max_width = self.max_width;
        c.dim_opacity = self.dim_opacity;
        c.lead_ms = self.lead_ms;
        c.max_fps = self.max_fps;
        c.monitor = self.monitor;
        c.pulse_and_color = self.pulse_and_color;
        c.style = self.style.clone();
        c.next_line = self.next_line;
        c.show_title = self.show_title;
        c.title_position = self.title_position.clone();
        c.shadow = self.shadow;
        c.outline = self.outline;
        c.zones = self.zones.clone();
        c.colors = self.colors.clone();
    }
}

impl Config {
    /// The profile for the program in front, if any.
    pub fn profile_for(&self, proc_name: &str, title: &str) -> Option<&Profile> {
        let p = proc_name.to_lowercase();
        let t = title.to_lowercase();
        self.profiles.iter().find(|pr| {
            let a = pr.app.trim().to_lowercase();
            !a.is_empty() && (p == a || t.contains(&a))
        })
    }

    /// Settings with a profile's overrides applied.
    pub fn with_profile(&self, pr: Option<&Profile>) -> Config {
        let mut c = self.clone();
        if let Some(s) = pr.and_then(|p| p.settings.as_ref()) {
            s.apply(&mut c);
        }
        c
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Zones {
    pub margin: f32,
    pub center_width: f32,
    pub center_height: f32,
    pub bottom: f32,
    pub min_distance: f32,
    /// Own blocked areas drawn on the screen, as fractions of the monitor.
    pub areas: Vec<Area>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Colors {
    pub calm: String,
    pub energetic: String,
    pub plain: String,
    pub outline: String,
    /// Sung text follows the mood (calm/energetic) instead of `plain`.
    pub mood: bool,
    /// Text not sung yet; "" = same colour as the sung text.
    pub upcoming: String,
    pub shadow: String,
    /// Next-line preview; "" = like the upcoming text.
    pub next: String,
    /// Title card; "" = like the sung text.
    pub title: String,
    pub outline_alpha: f32,
    pub shadow_alpha: f32,
    /// Glow strength (0 = off).
    pub glow: f32,
    pub next_opacity: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: "Segoe UI Variable Display".into(),
            font_weight: 600,
            size: 0.032,
            max_width: 0.40,
            dim_opacity: 0.40,
            lead_ms: 300,
            max_fps: 60,
            gpu: false,
            monitor: 0,
            pulse_and_color: true,
            style: "verlauf".into(),
            next_line: false,
            show_title: true,
            title_position: "zufall".into(),
            shadow: true,
            outline: true,
            players: vec!["spotify".into()],
            auto_sync: false,
            auto_update: true,
            zones: Zones::default(),
            colors: Colors::default(),
            profiles: Vec::new(),
        }
    }
}

impl Default for Zones {
    fn default() -> Self {
        Self { margin: 0.04, center_width: 0.30, center_height: 0.30, bottom: 0.18, min_distance: 0.22, areas: Vec::new() }
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            calm: "#DCEBFF".into(),
            energetic: "#FFEACC".into(),
            plain: "#FFFFFF".into(),
            outline: "#000000".into(),
            mood: true,
            upcoming: String::new(),
            shadow: "#000000".into(),
            next: String::new(),
            title: String::new(),
            outline_alpha: 0.5,
            shadow_alpha: 0.6,
            glow: 1.0,
            next_opacity: 0.4,
        }
    }
}

impl Config {
    pub fn sanitize(mut self) -> Self {
        self.size = self.size.clamp(0.008, 0.2);
        self.max_width = self.max_width.clamp(0.1, 0.95);
        self.dim_opacity = self.dim_opacity.clamp(0.0, 1.0);
        self.lead_ms = self.lead_ms.clamp(0, 3000);
        self.max_fps = self.max_fps.clamp(10, 240);
        if !["zufall", "mitte", "oben"].contains(&self.title_position.as_str()) {
            self.title_position = "zufall".into();
        }
        let col = &mut self.colors;
        col.outline_alpha = col.outline_alpha.clamp(0.0, 1.0);
        col.shadow_alpha = col.shadow_alpha.clamp(0.0, 1.0);
        col.glow = col.glow.clamp(0.0, 2.0);
        col.next_opacity = col.next_opacity.clamp(0.05, 1.0);
        self.style = self.style.trim().to_lowercase();
        if !STYLES.contains(&self.style.as_str()) {
            self.style = "verlauf".into();
        }
        self.font_weight = self.font_weight.clamp(100, 950);
        let z = &mut self.zones;
        z.margin = z.margin.clamp(0.0, 0.3);
        z.center_width = z.center_width.clamp(0.0, 0.9);
        z.center_height = z.center_height.clamp(0.0, 0.9);
        z.bottom = z.bottom.clamp(0.0, 0.6);
        z.min_distance = z.min_distance.clamp(0.0, 0.8);
        for a in &mut z.areas {
            a.x = a.x.clamp(0.0, 1.0);
            a.y = a.y.clamp(0.0, 1.0);
            a.w = a.w.clamp(0.0, 1.0 - a.x);
            a.h = a.h.clamp(0.0, 1.0 - a.y);
        }
        z.areas.retain(|a| a.w > 0.002 && a.h > 0.002);
        self.profiles.retain(|p| !p.app.trim().is_empty());
        let base = Config { profiles: Vec::new(), ..self.clone() };
        for p in &mut self.profiles {
            p.app = p.app.trim().to_lowercase();
            // Fold v1.2 single overrides into full settings.
            if p.settings.is_none() && (p.size.is_some() || p.center.is_some() || p.bottom.is_some()) {
                let mut s = ProfileSettings::from_config(&base);
                if let Some(v) = p.size {
                    s.size = v;
                }
                if let Some(v) = p.center {
                    s.zones.center_width = v;
                    s.zones.center_height = v;
                }
                if let Some(v) = p.bottom {
                    s.zones.bottom = v;
                }
                p.settings = Some(s);
            }
            p.size = None;
            p.center = None;
            p.bottom = None;
            if let Some(s) = &p.settings {
                let mut c = base.clone();
                s.apply(&mut c);
                let c = c.sanitize();
                p.settings = Some(ProfileSettings::from_config(&c));
            }
        }
        // An empty list is allowed (all player groups switched off).
        for p in &mut self.players {
            *p = p.to_lowercase();
        }
        self
    }
}

/// RGB in 0..1
pub fn parse_color(s: &str, fallback: [f32; 3]) -> [f32; 3] {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 {
        return fallback;
    }
    let v = match u32::from_str_radix(h, 16) {
        Ok(v) => v,
        Err(_) => return fallback,
    };
    [
        ((v >> 16) & 0xFF) as f32 / 255.0,
        ((v >> 8) & 0xFF) as f32 / 255.0,
        (v & 0xFF) as f32 / 255.0,
    ]
}

pub fn roaming_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Lyrica")
}

pub fn local_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(roaming_dir);
    base.join("Lyrica")
}

pub fn config_path() -> PathBuf {
    roaming_dir().join("lyrica.toml")
}

pub fn lrc_dir() -> PathBuf {
    roaming_dir().join("lrc")
}

pub fn cache_dir() -> PathBuf {
    local_dir().join("cache")
}

pub fn ensure_dirs() {
    let _ = std::fs::create_dir_all(roaming_dir());
    let _ = std::fs::create_dir_all(lrc_dir());
    let _ = std::fs::create_dir_all(cache_dir());
    let p = config_path();
    if !p.exists() {
        save(&Config::default());
    }
}

pub fn load() -> Config {
    match std::fs::read_to_string(config_path()) {
        Ok(s) => match toml::from_str::<Config>(&s) {
            Ok(c) => c.sanitize(),
            Err(e) => {
                crate::log(&format!("config parse error: {e}"));
                Config::default()
            }
        },
        Err(_) => Config::default(),
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub hidden: bool,
    /// Tray icon was moved out of the overflow once; later user choices are respected.
    pub promoted: bool,
}

pub fn load_state() -> State {
    std::fs::read_to_string(roaming_dir().join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_state(s: &State) {
    if let Ok(j) = serde_json::to_string(s) {
        let _ = std::fs::write(roaming_dir().join("state.json"), j);
    }
}

pub fn load_offsets() -> HashMap<String, i64> {
    std::fs::read_to_string(roaming_dir().join("offsets.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_offsets(o: &HashMap<String, i64>) {
    if let Ok(j) = serde_json::to_string_pretty(o) {
        let _ = std::fs::write(roaming_dir().join("offsets.json"), j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_matching() {
        let mut c = Config::default();
        let mut ps = ProfileSettings::from_config(&c);
        ps.size = 0.02;
        ps.zones.bottom = 0.3;
        c.profiles.push(Profile { app: "minecraft".into(), settings: Some(ps), ..Default::default() });
        c.profiles.push(Profile { app: "cs2".into(), hide: true, ..Default::default() });
        assert!(c.profile_for("javaw", "Minecraft 1.21.4 - Singleplayer").is_some());
        assert!(c.profile_for("cs2", "Counter-Strike 2").unwrap().hide);
        assert!(c.profile_for("chrome", "YouTube").is_none());
        let e = c.with_profile(c.profile_for("javaw", "Minecraft"));
        assert_eq!(e.size, 0.02);
        assert_eq!(e.zones.bottom, 0.3);
        assert_eq!(e.zones.center_width, c.zones.center_width);
    }

    #[test]
    fn migrates_old_profile_fields() {
        let src = "size = 0.03\n[[profiles]]\napp = \"minecraft\"\nsize = 0.02\nbottom = 0.3\n";
        let c: Config = toml::from_str::<Config>(src).unwrap().sanitize();
        let s = c.profiles[0].settings.as_ref().unwrap();
        assert_eq!(s.size, 0.02);
        assert_eq!(s.zones.bottom, 0.3);
        assert_eq!(c.profiles[0].size, None);
    }

    #[test]
    fn render_roundtrips() {
        let mut c = Config::default();
        c.size = 0.05;
        c.font = "Bahnschrift".into();
        c.zones.bottom = 0.2;
        c.zones.areas.push(Area { x: 0.1, y: 0.8, w: 0.25, h: 0.125 });
        c.zones.areas.push(Area { x: 0.7, y: 0.05, w: 0.2, h: 0.3 });
        c.max_width = 1.0f32.min(0.5);
        let mut ps = ProfileSettings::from_config(&c);
        ps.size = 0.028;
        ps.font = "Georgia".into();
        ps.zones.areas.push(Area { x: 0.3, y: 0.85, w: 0.4, h: 0.1 });
        c.profiles.push(Profile { app: "minecraft".into(), settings: Some(ps), ..Default::default() });
        c.profiles.push(Profile { app: "valorant".into(), hide: true, ..Default::default() });
        let back: Config = toml::from_str(&render(&c)).unwrap();
        assert_eq!(back, c);
        let d: Config = toml::from_str(&render(&Config::default())).unwrap();
        assert_eq!(d, Config::default());
    }
}
