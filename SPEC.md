# Lyrica – Spezifikation v1

Leichtgewichtiges Windows-Overlay, das zeitsynchrone Lyrics des gerade in Spotify laufenden Songs als verteilte Satz-Schnipsel über allem anzeigt – ohne Einfluss auf Spiele oder andere Programme.

Stand: 2026-11-29 (Grilling-Session, alle Punkte entschieden)

## Ziele

- Minimaler Ressourcenverbrauch: Ziel < 15 MB RAM, ~0 % CPU im Leerlauf, < 1 % CPU (ein Kern) während Wiedergabe.
- Kein spürbarer Einfluss auf Spiele (FPS, Input, Fokus).
- Lyrics ohne wahrnehmbare Verzögerung zum Gesang.

## 1. Erkennung der Wiedergabe

- Quelle: Windows-Mediensitzung (`GlobalSystemMediaTransportControlsSessionManager`).
- Kein Spotify-Login, kein API-Key.
- Event-basiert: Songwechsel, Play/Pause, Timeline-Änderung (Seek).
- Position: Windows liefert sie grob → eigene lokale Uhr interpoliert, bei Timeline-Events neu abgleichen.
- Nur Spotify (App-ID `Spotify.exe`); weitere Player per `.toml` freischaltbar.

## 2. Lyrics-Quelle

- Hauptquelle: LRCLIB (`lrclib.net`), Suche nach Titel + Künstler + Songlänge.
- Treffer nur akzeptieren, wenn Songlänge auf ±2 s passt; sonst nichts anzeigen.
- Lokaler Cache: jeder Song nach erstem Abruf gespeichert, danach kein Netz nötig.
- Eigener Ordner für `.lrc`-Dateien; hat Vorrang vor LRCLIB.
- Laden direkt beim Songwechsel.
- Keine inoffiziellen Quellen (Musixmatch, Spotify-intern).

## 3. Aufhellen innerhalb des Satzes

- Weicher Hell-Verlauf links → rechts (Karaoke-Stil), gesungen = hell, kommend = gedimmt.
- Geschwindigkeit nach Silben gewichtet, verteilt auf die Dauer bis zur nächsten Zeile.
- Pausen-Obergrenze: ist die Zeit bis zur nächsten Zeile deutlich länger als die geschätzte Sing-Dauer, endet der Verlauf früher und der Satz bleibt stehen.
- Keine Audio-Analyse für Wort-Timing.

## 4. Tempo, Energie, Stimmung

- Tempo: aus Zeilendichte der Zeitstempel, optional grobe BPM-Schätzung.
- Energie: WASAPI-Loopback, nur Lautstärke (RMS) über die Zeit. Keine FFT, keine Stimmentrennung.
- Stimmung: grob abgeleitet aus Energie + Tempo.

## 5. Visuelle Reaktion

| Signal | Wirkung |
|---|---|
| Tempo | Ein-/Ausblendgeschwindigkeit (schnell = knackig, Ballade = weich) |
| Energie | Schriftgröße ±15 %, Glühstärke |
| Beat | Pulsieren ~3 %, nur bei stabiler BPM-Schätzung |
| Pause | Lange Instrumentalpause: Satz blendet aus, Bildschirm leer; nächster Satz mit ~300 ms Vorlauf |
| Stimmung | Dezenter Farbton: ruhig = kühles Weißblau, energisch = warmes Weißgold |

- Pulsieren und Farbe per Tray-Menü / `.toml` abschaltbar.

## 6. Platzierung

- Pro Satz zufällige Position, aber mit Sperrzonen:
  - Mitte: ~30 % Breite × 30 % Höhe (Fadenkreuz).
  - Unten: ~18 % (Hotbar, Chat, Taskleiste).
  - 4 % Rand ringsum.
- Mindestabstand zum vorherigen Satz.
- Nie abgeschnitten: Umbruch oder Verkleinern, bis es in die freie Fläche passt.
- Sperrzonen in `.toml` anpassbar.

## 7. Monitor

- Folgt dem Monitor des aktiven Fensters (`SetWinEventHook`, `EVENT_SYSTEM_FOREGROUND`).
- Optional fester Monitor per `.toml`.

## 8. Fenster & Vollbild

- Overlay-Fenster: `WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`.
  - Nimmt nie Fokus, Klicks/Tasten gehen durch, nicht in Taskleiste/Alt+Tab.
- Randloses Vollbild / Fenstermodus: sicher unterstützt.
- Exklusives Vollbild: früh mit Minecraft Java testen.
- Falls Test scheitert: separater späterer Schritt = Fabric-Mod, der Lyrics lokal von Lyrica empfängt und ins HUD zeichnet.
- Kein Grafik-Hook / keine Injection.

## 9. Technik

- Rust, offizielle `windows`-Crate.
- Rendering: Direct2D + DirectWrite (GPU), über DirectComposition mit transparentem Swapchain.
- Nur rendern, wenn sich etwas bewegt; sonst 0 FPS. Max. 60 FPS.
- Einzelne `.exe`, keine Runtime.

## 10. Steuerung

- Tray-Icon, Rechtsklick-Menü:
  - Lyrics ein/aus
  - Pulsieren/Farbe ein/aus
  - Timing früher / später (0,25 s, pro Song gespeichert)
  - Einstellungsdatei öffnen
  - Mit Windows starten
  - Beenden
- Kein Hotkey.
- `lyrica.toml` mit Live-Reload (Änderung beim Speichern sofort aktiv).
- Kein Einstellungsfenster in v1.

## 11. Sonderfälle

| Fall | Verhalten |
|---|---|
| Keine Lyrics | Nichts anzeigen, kein Hinweistext |
| Instrumental | Nichts |
| Werbung / Podcast | Nichts |
| Falscher Treffer | Nur bei Länge ±2 s akzeptieren, sonst nichts |
| Seek / Skip | Sofort zum richtigen Satz springen, schnell umblenden |
| Pause in Spotify | Satz gedimmt stehen lassen, nach 5 s ausblenden; bei Play nahtlos weiter |
| Timing daneben | Tray: früher/später, pro Song gespeichert |
| Andere Player | Ignoriert, per `.toml` freischaltbar |
| Offline | Nur Cache |

## 12. Aussehen

- Schrift: Segoe UI Variable Semibold (systemeigen).
- Grundgröße: ~3,2 % der Bildschirmhöhe (≈35 px @1080p, ≈46 px @1440p).
- Gesungen 100 % Deckkraft, kommend 40 %.
- Lesbarkeit: weicher dunkler Schatten + dünne dunkle Kontur, keine Box.
- Max. 40 % Bildschirmbreite, Umbruch auf max. 2 Zeilen.
- Zentriert um zufällige Position.
- Alles in `.toml` anpassbar.

## Offene Prüfpunkte

- Exklusives Vollbild Minecraft Java: Overlay sichtbar?
- Gemessener RAM/CPU gegen Zielwerte.
- Qualität der Silben-Schätzung bei Deutsch/Englisch.

## Stand v1 (2026-11-29)

Gebaut in Rust (`src/`), Release-Build `target/release/lyrica.exe` (~0,7 MB).

Gemessen (Demo-Modus `LYRICA_DEMO=1`, durchgehend animiert, 1920×1080-Monitor):

| Modus | CPU (ein Kern) | Privater RAM |
|---|---|---|
| Leerlauf, kein Spotify | 0 % | ~3 MB |
| Anzeige, CPU-Zeichnen (Standard, `gpu = false`) | ~2,8 % | ~20 MB |
| Anzeige, GPU-Zeichnen (`gpu = true`) | ~3,4 % | ~72 MB |
| Anzeige mit `max_fps = 30` (GPU) | ~2,0 % | – |

Abweichung von der Spezifikation: Das Ziel „< 1 % CPU während Wiedergabe“ wird nicht erreicht, solange der Hell-Verlauf animiert. Die Grafik wird nur erzeugt, solange ein Satz sichtbar ist, und 20 s nach dem letzten Satz wieder freigegeben.

Verifiziert: Unit-Tests (LRC-Parser, Silben, Sperrzonen), LRCLIB-Abruf live (`cargo test -- --ignored`), Darstellung per Screenshot (Hell-Verlauf, Schatten, Platzierung, Monitor des aktiven Fensters).

Noch nicht verifiziert: Live-Test mit Spotify, exklusives Vollbild in Minecraft, Tray-Menü per Klick.

Dateien: Einstellungen `%APPDATA%\Lyrica\lyrica.toml`, eigene LRC-Dateien `%APPDATA%\Lyrica\lrc\` (Name `Künstler - Titel.lrc`), Cache `%LOCALAPPDATA%\Lyrica\cache\`, Log `%LOCALAPPDATA%\Lyrica\lyrica.log`.

## Stand v1.1 (2026-11-30)

- Tray-Symbol: beim ersten Start einmalig aus dem Überlauf in die sichtbare Taskleiste geholt (`HKCU\Control Panel\NotifyIconSettings\…\IsPromoted = 1`). Verschiebt man es danach selbst zurück, bleibt es dort (`state.json: promoted`).
- Linksklick aufs Symbol (oder Lyrica ein zweites Mal starten) öffnet das Einstellungsfenster; Rechtsklick öffnet das Menü.
- Einstellungsfenster (`src/settings.rs`): eigenes dunkles Direct2D-Fenster, nur solange offen. Live-Vorschau mit demselben Renderer wie das Overlay (echte Größe, Hell-Verlauf, Puls, Stimmungsfarbe). Reiter:
  - Aussehen: Schrift, Stärke, Größe, Deckkraft kommender Text, Schatten, Kontur, Farbschema
  - Bewegung: Pulsieren und Farbe, Vorlauf, Bilder pro Sekunde
  - Position: Monitor, Satzbreite, Sperrzonen (Vorschau zeigt Bildschirmskizze mit Sperrzonen und Probe-Platzierung)
  - System: CPU/GPU-Zeichnen, Autostart, Datei/LRC-Ordner öffnen
- Änderungen wirken sofort aufs Overlay (Satz bleibt an seiner Stelle) und werden nach 250 ms in `lyrica.toml` gespeichert (mit Kommentaren).
- „Zurücksetzen“ mit Bestätigung (zweiter Klick innerhalb von 3 s) stellt alle Einstellungen auf Standard.
- Testhilfe: `LYRICA_SETTINGS_AT="x,y"` öffnet das Fenster an einer Position, ohne den Fokus zu nehmen; `--settings` öffnet es beim Start.

## Stand v1.2 (2026-11-30)

- **Tempo-Versionen:** Titel mit „nightcore“, „sped up“, „slowed“ (in Klammern oder als „ - …“-Teil, auch im Künstlernamen) werden erkannt. Ablauf:
  1. Normale Suche (±2 s).
  2. Gleicher Titel + Künstler mit bis zu 8 s Längenunterschied (andere Datei derselben Version).
  3. Originalsong per Titel suchen; Verhältnis Original-/Tracklänge muss passen (schnell 1,05–1,6, langsam 0,55–0,96). Nur eindeutig: Originalkünstler steht in Titel/Künstler/Album oder es passt genau ein Künstler. Zeitstempel werden mit dem Verhältnis umgerechnet.
  - Cache speichert das Verhältnis (`rate`); ältere „nicht gefunden“-Einträge werden neu gesucht (`v`).
- **Profile pro Programm** (`[[profiles]]` in `lyrica.toml`, Reiter „Programme“): `app` = Prozessname oder Teil des Fenstertitels (Java-Spiele wie Minecraft über den Titel). Pro Profil: Lyrics anzeigen/ausblenden, eigene Größe, Mitte frei, Unten frei. Wert-Anzeige „Standard“ = globale Einstellung; Klick auf den Wert setzt zurück. Wechsel des Vordergrundprogramms wendet das Profil sofort an.

## Stand v1.3 (2026-12-01)

- Profil anlegen über „Hinzufügen …“ im Reiter „Programme“: Liste der laufenden Programme (`src/apps.rs`). Programme mit Audio-Sitzung (wie im Lautstärkemixer, lila Punkt) zuerst, dann Programme mit sichtbarem Fenster. Lyrica, Explorer und Systemprozesse ausgeblendet; Java-Spiele heißen nach dem Fenstertitel (z. B. „minecraft“). Mausrad scrollt, Klick daneben schließt.
- Ersetzt „Zuletzt aktiv“, das beim Öffnen über die Taskleiste immer „explorer“ zeigte.
- Programmliste in Gruppen „Spielt Ton“ / „Weitere Fenster“.
- Overlay holt sich alle 0,5 s den obersten Platz zurück, solange ein Satz sichtbar ist; Log schreibt bei Fensterwechsel Prozess, Topmost und Vollbild-Abdeckung.
- **Minecraft-Vollbild (NVIDIA)** im Reiter System (`src/nvidia.rs`): setzt im Treiberprofil „Minecraft“ die Einstellung „Vulkan/OpenGL present method“ (`0x20D690F8`) auf 1 = „Auf DXGI-Swapchain geschichtet“; Aus löscht den Eintrag (Treiberstandard). Im Test von Hand bestätigt: damit ist Lyrica in jedem Vollbild sichtbar. Fehlen Rechte, startet Lyrica sich mit `--nvidia-fix on|off` über die Windows-Administratorabfrage. Funktions-IDs aus NVIDIAs `nvapi_interface.h` geprüft. Schalter nur sichtbar, wenn NVIDIA-Treiber und Profil vorhanden.
- **Eigene Sperrflächen** (`zones.areas` in `lyrica.toml`, Anteile des Monitors): Reiter Position → „Einzeichnen“ öffnet einen Vollbild-Editor (`src/zone_editor.rs`) auf dem Monitor unter dem Mauszeiger, halbtransparent über dem echten Bild. Ziehen auf freier Fläche = neue rote Box, Box ziehen = verschieben, Ecke unten rechts = Größe, × oder Rechtsklick = löschen, „Alle löschen“, „Anderer Monitor“, „Fertig“/Esc. Änderungen wirken sofort und werden gespeichert; die Regler-Sperrzonen werden blass mit angezeigt. Testhilfe: `LYRICA_EDITOR_MONITOR=n`.

## Stand v1.4 (2026-12-01)

- NVIDIA-Schalter: Treiber nimmt die Änderung im Test ohne Adminrechte an („changed directly“), daher keine Windows-Abfrage – gewollt.
- **Einstellungen pro Programm:** Reiter „Programme“ zeigt die Liste (Name, Status „wie allgemein“ / „eigene Einstellungen“ / „ausgeblendet“, „Bearbeiten“, ×). „Hinzufügen …“ → Programm aus der Liste wählen → öffnet direkt den Bearbeiten-Modus.
- **Bearbeiten-Modus:** Oben in der Vorschau steht das Programm (lila Pille mit × zum Verlassen), Fenstertitel „Einstellungen für …“. Die Reiter Aussehen, Bewegung, Position (inkl. eingezeichneter Sperrflächen) gelten dann nur für dieses Programm; System ist ausgeblendet. Im Reiter Programme: Lyrics hier anzeigen/ausblenden, „Wie allgemein“ (eigene Einstellungen verwerfen), „Zurück zu allgemein“. „Zurücksetzen“ unten setzt im Bearbeiten-Modus nur das Programm zurück, sonst alles außer den Programmen.
- Speicherung: `[[profiles]]` mit `[profiles.settings]` (volle Kopie der Reiter-Werte, sobald etwas geändert wurde). Alte Einzelwerte (size/center/bottom) werden beim Laden übernommen.

## Stand v1.5 (2026-12-01)

- **Animation durch Windows (DirectComposition):** Jeder Satz wird einmal in Composition-Surfaces gerendert (gedimmt, hell, hell mit Schatten, Glühen, nächste Zeile). Hell-Verlauf (weiche Kante aus drei Bändern), Schreibmaschine (Stufen), Wort-Animationen, Ein-/Ausblenden und Beat-Puls sind DirectComposition-Animationen, die DWM selbst abspielt. Pause/Seek/Timing-Korrektur bauen die Animationen zum aktuellen Zeitpunkt neu. Gemessen im Demo-Modus: **~0,5 % eines Kerns** statt ~2,8 %. „Bilder pro Sekunde“ entfällt dadurch im Fenster (`max_fps` wird nicht mehr genutzt).
- **Anzeigestile** (`style`, Reiter Bewegung, auch pro Programm): Verlauf, Schreibmaschine, Wörter einfliegen, Welle, Ganzer Satz. Vorschau im Einstellungsfenster zeigt den Stil.
- **Nächste Zeile darunter** (`next_line`), klein und gedimmt.
- **Titel beim Songstart** (`show_title`): „Titel – Künstler“ für ~3 s, solange noch keine Zeile dran ist.
- **Player-Schalter** im Reiter System: Spotify, Browser (Chrome, Edge, Firefox, Opera, Brave, Vivaldi – z. B. YouTube Music), Weitere (VLC, Apple Music, iTunes, Tidal, Deezer, foobar2000, MusicBee, AIMP, Medienwiedergabe, Amazon Music, YouTube-Music-App).
- Testhilfe: `LYRICA_TEST_POINT="x,y"` legt das Overlay auf den Monitor an diesem Punkt (Demo nicht auf dem Monitor laufen lassen, auf dem gerade gespielt wird).

## Stand v1.6 (2026-12-01)

- **Wörter einfliegen / Welle:** Wort-Ausschnitte kacheln die Fläche lückenlos ohne Überlappung (bis zur Mitte der Lücke zum Nachbarwort, vertikal bis zu den Zeilengrenzen). Überhänge (f, t, g) und Schatten werden nicht mehr abgeschnitten.
- **Reiter neu:** Text, Farben, Effekte, Position, Apps, System (im Bearbeiten-Modus ohne System). Fenster höher (700).
- **Reiter Farben:** Vorlagen, Stimmungsfarben an/aus (getrennt vom Puls), Ruhig/Energisch bzw. Gesungener Text, Kommender Text (Farbe + Deckkraft), Kontur (Farbe + Stärke), Schatten (Farbe + Stärke), Glühen (0–200 %), Nächste Zeile (Farbe + Deckkraft), Titel (Farbe). Farbwähler mit Sättigung/Helligkeit-Feld, Farbton-Balken, 12 Schnellfarben und „Automatisch“ für Kommender Text / Nächste Zeile / Titel. Gilt auch pro Programm.
- **Titel-Position** im Reiter Effekte: Zufällig, Mitte, Oben.
- **Webseiten:** Titel wie „Künstler - Song (Official Video)“ werden zerlegt; Videozusätze in Klammern, „| …“, Hashtags, „ - YouTube“ entfernt; Kanalnamen ohne „VEVO“/„ - Topic“. Gilt für alle Player außer Spotify.
- Fix: Eigene Speicherung von `lyrica.toml` löste ein Neuladen aus, das schnell folgende Änderungen zurücksetzte. Lyrica erkennt jetzt den selbst geschriebenen Stand.

## Stand v1.7 (2026-12-01)

- Farbwähler: Sättigung läuft jetzt wie gezeichnet (links weiß, rechts volle Farbe).
- **Wortgenaue Zeitstempel:** Enhanced-LRC (`[mm:ss.xx] <mm:ss.xx>Wort <mm:ss.xx>Wort …`) wird ausgewertet; der Verlauf/die Wort-Animationen laufen dann exakt nach den Wortzeiten statt nach der Silbenschätzung (auch bei Tempo-Versionen mitskaliert).
- **Klartext-Lyrics:** LRCLIB-`plainLyrics` werden mitgeholt und im Cache gespeichert (Cache-Version 3), damit Songs ohne Zeitstempel synchronisiert werden können.
- **Song synchronisieren** (Menü des Symbols, aktiv wenn Text bekannt): Fenster zeigt vorige/aktuelle/nächste Zeilen; Leertaste oder Klick auf „Leertaste“ setzt den Start der aktuellen Zeile (120 ms Reaktionsausgleich), Rücktaste = zurück, Enter = speichern, Esc = abbrechen. Gespeichert als `Künstler - Titel.lrc` im LRC-Ordner, sofort geladen; alte manuelle Timing-Korrektur des Songs wird verworfen.
- **Auto-Abgleich (experimentell, Reiter Effekte, standardmäßig aus):** Audio-Analyse misst Einsätze im Stimmbereich (300–3000 Hz). Alle 8 s vergleicht Lyrica die letzten ~30 s mit Zeilen-/Wortstarts (±1,5 s) und verschiebt das Timing bei klarer Übereinstimmung schrittweise (eigener Wert pro Song, zusätzlich zur manuellen Korrektur; Log zeigt jede Entscheidung).
- Testhilfe: `LYRICA_TEST_SYNC=1` öffnet das Sync-Fenster, sobald Text da ist.
- Synchronisieren ist immer verfügbar, sobald ein Song läuft (Menü des Symbols und Einstellungen → Effekte → „Aktueller Song: Synchronisieren“). Ohne gefundenen Text bietet das Fenster „Text aus Zwischenablage“ an; mit Text kann er über „Text einfügen“ ersetzt werden (eine Lyrics-Zeile pro Zeile, Leerzeilen und [Chorus]-Marken fallen weg).

## Stand v1.8 (2026-12-01) – Design

Weg vom generischen Look (Lila, Verläufe, Pillen, Karten überall), hin zu einem nüchternen Werkzeug:
- Palette: warmes Anthrazit `#1A1917`, Linien `#3A3833`, Text `#ECE8E1`, gedämpft `#8E8A82`, **ein** Akzent Bernstein `#E5A13A` (Text darauf `#1A1714`).
- Formen: max. 3 px Rundung, 1-px-Linien statt gefüllter Flächen; Reiter als Text mit Unterstrich; Auswahlfelder als Rahmen mit Akzent-Strich unter der Auswahl; Schalter und Regler-Griffe rechteckig, Regler mit Teilstrichen.
- Schrift: Beschriftungen Segoe UI, Bedienelemente/Überschriften Bahnschrift, Zahlen Cascadia Mono.
- Vorschau: Schachbrettmuster (Transparenz) statt Sternenhimmel; Programm-Kennung als eckiges Bernstein-Schild.
- Farbvorlagen und Schnellfarben als Quadrate.
- Gleiche Palette in Sync-Fenster und Sperrflächen-Editor.
- Neues Symbol: Bernstein-Quadrat mit drei dunklen Textzeilen (Taskleiste und Fenster).
