//! Windows media session (GSMTC) watcher. Event driven; a slow 3 s fallback catches missed events.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
    pub playing: bool,
    /// Playback position at `captured`.
    pub position_ms: i64,
    pub captured: Instant,
    /// Changes whenever the player reported a new timeline (seek, play, pause, track).
    pub timeline_stamp: i64,
}

impl Snapshot {
    pub fn key(&self) -> String {
        format!("{} - {}", self.artist, self.title)
    }
    fn same(&self, o: &Snapshot) -> bool {
        self.title == o.title
            && self.artist == o.artist
            && self.album == o.album
            && self.duration_ms == o.duration_ms
            && self.playing == o.playing
            && self.timeline_stamp == o.timeline_stamp
    }
}

fn now_filetime() -> i64 {
    let ft = unsafe { GetSystemTimePreciseAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn read(session: &Session) -> windows::core::Result<Option<Snapshot>> {
    let props = session.TryGetMediaPropertiesAsync()?.join()?;
    let title = props.Title()?.to_string();
    if title.trim().is_empty() {
        return Ok(None);
    }
    let artist = props.Artist()?.to_string();
    let album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
    // Websites (YouTube etc.) send "Artist - Song (Official Video)" as title and the channel as artist.
    let source = session.SourceAppUserModelId().map(|h| h.to_string().to_lowercase()).unwrap_or_default();
    let (title, artist) = if source.contains("spotify") { (title, artist) } else { clean_web(&title, &artist) };
    let tl = session.GetTimelineProperties()?;
    let start = tl.StartTime()?.Duration;
    let end = tl.EndTime()?.Duration;
    let pos = tl.Position()?.Duration;
    let updated = tl.LastUpdatedTime()?.UniversalTime;
    let info = session.GetPlaybackInfo()?;
    let playing = info.PlaybackStatus()? == Status::Playing;
    let captured = Instant::now();
    let mut position = (pos - start) / 10_000;
    if playing && updated > 0 {
        let elapsed = (now_filetime() - updated) / 10_000;
        if (0..6 * 3600 * 1000).contains(&elapsed) {
            position += elapsed;
        }
    }
    let duration = ((end - start) / 10_000).max(0);
    if duration > 0 {
        position = position.clamp(0, duration);
    }
    Ok(Some(Snapshot {
        title,
        artist,
        album,
        duration_ms: duration,
        playing,
        position_ms: position.max(0),
        captured,
        timeline_stamp: updated ^ (pos << 1) ^ playing as i64,
    }))
}

fn find_session(manager: &Manager, players: &[String]) -> Option<Session> {
    let sessions = manager.GetSessions().ok()?;
    let n = sessions.Size().ok()?;
    let mut best: Option<Session> = None;
    for i in 0..n {
        let Ok(s) = sessions.GetAt(i) else { continue };
        let id = s.SourceAppUserModelId().map(|h| h.to_string().to_lowercase()).unwrap_or_default();
        if players.iter().any(|p| id.contains(p.as_str())) {
            let playing = s
                .GetPlaybackInfo()
                .and_then(|i| i.PlaybackStatus())
                .map(|st| st == Status::Playing)
                .unwrap_or(false);
            if playing {
                return Some(s);
            }
            if best.is_none() {
                best = Some(s);
            }
        }
    }
    best
}

pub enum Event {
    Snapshot(Option<Snapshot>),
}

/// Runs forever on its own thread. `notify` wakes the UI after each send.
pub fn run(tx: Sender<Event>, notify: impl Fn() + Send + 'static, players: std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    let manager = loop {
        match Manager::RequestAsync().and_then(|op| op.join()) {
            Ok(m) => break m,
            Err(e) => {
                crate::log(&format!("media: manager error {e:?}"));
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    };
    let (sig_tx, sig_rx) = channel::<()>();
    {
        let s = sig_tx.clone();
        let _ = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = s.send(());
            Ok(())
        }));
    }
    let mut current: Option<(Session, HSTRING, [i64; 3])> = None;
    let mut last: Option<Snapshot> = None;
    let mut sent_any = false;
    loop {
        let wanted = players.lock().map(|p| p.clone()).unwrap_or_default();
        let found = find_session(&manager, &wanted);
        let found_id = found.as_ref().and_then(|s| s.SourceAppUserModelId().ok());
        let changed = match (&current, &found_id) {
            (Some((_, id, _)), Some(fid)) => id != fid,
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some((s, _, tokens)) = current.take() {
                let _ = s.RemoveMediaPropertiesChanged(tokens[0]);
                let _ = s.RemoveTimelinePropertiesChanged(tokens[1]);
                let _ = s.RemovePlaybackInfoChanged(tokens[2]);
            }
            if let (Some(s), Some(id)) = (found.clone(), found_id.clone()) {
                let a = sig_tx.clone();
                let b = sig_tx.clone();
                let c = sig_tx.clone();
                let t0 = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| { let _ = a.send(()); Ok(()) })).unwrap_or_default();
                let t1 = s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| { let _ = b.send(()); Ok(()) })).unwrap_or_default();
                let t2 = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| { let _ = c.send(()); Ok(()) })).unwrap_or_default();
                crate::log(&format!("media: attached to {}", id));
                current = Some((s, id, [t0, t1, t2]));
            }
        }
        let snap = current.as_ref().and_then(|(s, _, _)| read(s).ok().flatten());
        let differs = match (&snap, &last) {
            (Some(a), Some(b)) => !a.same(b),
            (None, None) => !sent_any,
            _ => true,
        };
        if differs {
            last = snap.clone();
            sent_any = true;
            if tx.send(Event::Snapshot(snap)).is_err() {
                return;
            }
            notify();
        }
        // Wait for an event; coalesce bursts (Spotify fires several at once).
        match sig_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(()) => {
                std::thread::sleep(Duration::from_millis(15));
                while sig_rx.try_recv().is_ok() {}
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Test mode (`LYRICA_DEMO=1`): a fake 32 s track that loops.
pub fn demo(tx: Sender<Event>, notify: impl Fn()) {
    loop {
        let s = Snapshot {
            title: "Demo".into(),
            artist: "Lyrica".into(),
            album: String::new(),
            duration_ms: 32_000,
            playing: true,
            position_ms: 0,
            captured: Instant::now(),
            timeline_stamp: crate::now_ms() as i64,
        };
        if tx.send(Event::Snapshot(Some(s))).is_err() {
            return;
        }
        notify();
        std::thread::sleep(Duration::from_secs(32));
    }
}


const VIDEO_WORDS: &[&str] = &[
    "official", "video", "audio", "lyric", "lyrics", "visualizer", "visualiser", "hd", "hq", "4k",
    "mv", "m/v", "clip", "explicit", "letra", "songtext", "remaster", "color coded", "sub español",
];

/// Turns a web player's metadata into (song, artist) for the lyrics search.
pub fn clean_web(title: &str, artist: &str) -> (String, String) {
    // Drop bracket groups that only describe the video.
    let mut t = String::new();
    let mut depth = 0;
    let mut group = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' | '【' | '{' => {
                if depth == 0 {
                    group.clear();
                }
                depth += 1;
                if depth > 1 {
                    group.push(c);
                }
            }
            ')' | ']' | '】' | '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let g = group.to_lowercase();
                    if !VIDEO_WORDS.iter().any(|w| g.contains(w)) {
                        t.push_str(&format!("({group})"));
                    }
                } else {
                    group.push(c);
                }
            }
            _ if depth > 0 => group.push(c),
            _ => t.push(c),
        }
    }
    // Channel tags after " | ", hashtags, and a browser's " - YouTube" suffix.
    if let Some(p) = t.find(" | ") {
        t.truncate(p);
    }
    if let Some(p) = t.find(" #") {
        t.truncate(p);
    }
    for suffix in [" - YouTube", " – YouTube", " - YouTube Music"] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.to_string();
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut a = artist.trim().to_string();
    for junk in [" - Topic", "VEVO", "Vevo", " Official", "Official "] {
        a = a.replace(junk, "");
    }
    let a = a.trim().to_string();
    // "Artist - Song": the title knows the real artist better than the channel name.
    for sep in [" - ", " – ", " — "] {
        if let Some(p) = t.find(sep) {
            let left = t[..p].trim();
            let right = t[p + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return (right.to_string(), left.to_string());
            }
        }
    }
    (t, a)
}

#[cfg(test)]
mod tests {
    use super::clean_web;

    #[test]
    fn youtube_titles() {
        assert_eq!(
            clean_web("Rick Astley - Never Gonna Give You Up (Official Music Video)", "Rick Astley"),
            ("Never Gonna Give You Up".into(), "Rick Astley".into())
        );
        assert_eq!(clean_web("Blinding Lights [Official Audio]", "The Weeknd - Topic"), ("Blinding Lights".into(), "The Weeknd".into()));
        assert_eq!(clean_web("Bad Guy (Lyrics)", "BillieEilishVEVO"), ("Bad Guy".into(), "BillieEilish".into()));
        assert_eq!(clean_web("Sia - Snowman | Christmas #shorts", "Sia"), ("Snowman".into(), "Sia".into()));
    }
}
