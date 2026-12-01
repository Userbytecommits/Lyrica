# Lyrica

Lyrica shows the lyrics of the song you are playing as small, timed snippets right on your screen – over games, videos and everything else, without getting in the way.

- **Click-through overlay**: never takes focus, mouse and keyboard go to your game.
- **Synced lyrics** from [LRCLIB](https://lrclib.net) (plus your own `.lrc` files), word-exact if the file has word stamps.
- **Light on resources**: one sentence is rendered once, Windows (DirectComposition) plays the animation – about 0.5 % of one CPU core while lyrics run.
- **Styles**: sweep, typewriter, words flying in, wave, whole sentence; next-line preview; title card at song start.
- **Placement**: random positions with blocked zones (crosshair, hotbar) and areas you draw on the real screen; per-program profiles.
- **Players**: Spotify, browsers (YouTube Music and others), VLC, Apple Music, Tidal, Deezer and more via the Windows media session.
- **Sync by hand**: tap Space at each line to create an `.lrc` for songs without timed lyrics.
- **Minecraft fullscreen** (NVIDIA): one switch sets the driver's present method so the overlay stays visible.

## Install

Download `Lyrica-Setup-<version>.exe` from [Releases](https://github.com/Userbytecommits/Lyrica/releases) and run it. No admin rights needed. Lyrica updates itself from the releases page.

## Build

```powershell
cargo build --release
```

Installer (Inno Setup 6):

```powershell
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" /DAppVersion=1.8.0 installer\lyrica.iss
```

A release is built automatically when a tag `v<version>` matching `Cargo.toml` is pushed.

## Files

- Settings: `%APPDATA%\Lyrica\lyrica.toml` (also editable in the settings window)
- Your own lyrics: `%APPDATA%\Lyrica\lrc\Artist - Title.lrc`
- Cache and log: `%LOCALAPPDATA%\Lyrica\`

Windows 10/11 only. The user interface is in German.
