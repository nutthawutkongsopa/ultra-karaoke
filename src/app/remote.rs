//! What the phone remote may do (`crate::remote` carries the messages), and Settings › Remote.

use super::*;
use crate::remote::{self, Event, Server};
use crate::theme;
use egui::RichText;
use serde_json::{Value, json};

const RESULTS: usize = 200;
const SETTINGS_OPEN: &str = "ปิดหน้าตั้งค่า (F12) ที่เครื่องก่อน";

/// The remote's part of the app.
#[derive(Default)]
pub(super) struct Remote {
    server: Option<Server>,
    clients: Vec<remote::Client>,
    /// The PIN the server was last started (or failed to start) with.
    pin: Option<String>,
    error: String,
    /// The command that takes back the one being done, for the phone's undo button (null: none).
    undo: Value,
    /// When clients are next told what changed.
    next: f64,
}

fn percent(gain: f32) -> i64 {
    (gain * 100.0).round() as i64
}

fn song_json(s: &Song) -> Value {
    let code = if s.kind == "YOUTUBE" { "" } else { &s.code };
    json!({"code": code, "title": s.title, "artist": s.artist, "kind": s.kind, "key": s.key, "transpose": s.transpose, "cut": s.cut})
}

/// What a search can be narrowed to.
fn remote_genres() -> Value {
    json!({"t": "genres", "ids": crate::genre::GENRES.map(|g| g.0), "names": crate::genre::GENRES.map(|g| t(g.1))})
}

/// The place in a list of `len` that a command means: `i`, if the name there is still the one the phone saw (`of`).
fn place(m: &Value, len: usize, name: impl Fn(usize) -> String) -> Option<usize> {
    let i = usize::try_from(m["i"].as_u64()?).ok().filter(|&i| i < len)?;
    (m["of"].as_str()? == name(i)).then_some(i)
}

/// Mixer commands change `cfg`; `false` = not one of them, or it does not fit.
fn mix(cfg: &mut EngineCfg, m: &Value) -> bool {
    let gain = |max: i64| m["gain"].as_i64().map(|g| g.clamp(0, max) as f32 / 100.0);
    match m["cmd"].as_str() {
        Some("strip") => {
            let Some(i) = place(m, cfg.groups.len(), |i| cfg.groups[i].name.clone()) else { return false };
            let s = &mut cfg.groups[i].strip;
            s.gain = gain(150).unwrap_or(s.gain);
            s.mute = m["mute"].as_bool().unwrap_or(s.mute);
            s.solo = m["solo"].as_bool().unwrap_or(s.solo);
        }
        Some("bus") => {
            let Some(i) = place(m, cfg.buses.len(), |i| cfg.buses[i].name.clone()) else { return false };
            cfg.buses[i].gain = gain(200).unwrap_or(cfg.buses[i].gain);
        }
        Some("profile") => {
            let Some(i) = place(m, cfg.profiles.len(), |i| crate::mixer_ui::profile_name(cfg, i)) else { return false };
            cfg.set_profile(i);
        }
        Some("mixer_reset") => cfg.reset_strips(),
        _ => return false,
    }
    true
}

impl App {
    /// Start or stop the server to match the saved settings (not the draft in an open settings window).
    fn sync_remote(&mut self, ctx: &egui::Context, now: f64) {
        let saved = self.settings_saved.as_ref().map_or(&self.prefs, |s| &s.0);
        let mut want = saved.remote.then(|| saved.remote_pin.clone());
        if want.as_ref().is_some_and(String::is_empty) {
            let pin = remote::new_pin();
            library::set_setting(&self.db, "remote_pin", &pin);
            self.prefs.remote_pin.clone_from(&pin);
            if let Some(s) = &mut self.settings_saved {
                s.0.remote_pin.clone_from(&pin);
            }
            want = Some(pin);
        }
        if self.remote.pin == want {
            return;
        }
        self.remote = Remote { pin: want.clone(), ..Default::default() }; // closes the old one, which frees the port shortly after
        let Some(pin) = want else { return };
        let ctx = ctx.clone();
        let wake = Arc::new(move || ctx.request_repaint());
        let mut started = Server::start(remote::PORT, pin.clone(), wake.clone());
        for _ in 0..5 {
            if started.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
            started = Server::start(remote::PORT, pin.clone(), wake.clone());
        }
        match started {
            Ok(s) => self.remote.server = Some(s),
            Err(e) => {
                self.remote.error = format!("{}: {e}", t("เปิดรีโมตไม่ได้"));
                self.toast(now, self.remote.error.clone());
            }
        }
    }

    /// Every frame: do what the phones asked, then tell them what changed.
    pub(super) fn poll_remote(&mut self, ctx: &egui::Context, now: f64) {
        self.sync_remote(ctx, now);
        let Some(server) = &self.remote.server else { return };
        let events: Vec<Event> = server.rx.try_iter().collect();
        let busy = !events.is_empty();
        // a fader sends many small moves: those of one frame are applied (and saved) together
        let mut mixed = None;
        for e in events {
            match e {
                Event::Joined(c) => {
                    self.toast(now, format!("{}: {}", t("รีโมตเชื่อมต่อแล้ว"), c.name));
                    self.remote.clients.push(c);
                }
                Event::Left(id) => self.remote.clients.retain(|c| c.id != id),
                Event::Found(id, seq, r) => {
                    let (songs, note) = match r {
                        Ok(s) if s.is_empty() => (s, t("ไม่พบคาราโอเกะ official ของเพลงนี้ ลองใส่ชื่อศิลปินด้วย วางลิงก์คลิป หรือเพิ่มช่อง").to_string()),
                        Ok(s) => (s, String::new()),
                        Err(e) => (Vec::new(), e),
                    };
                    self.remote_results(id, seq, songs, &note);
                }
                Event::Channel(id, r) => {
                    let (text, bad) = if self.settings_saved.is_some() {
                        (t(SETTINGS_OPEN).to_string(), true) // opened since it was asked for
                    } else {
                        let said = self.add_channel(r);
                        self.prefs.save(&self.db);
                        said
                    };
                    self.remote_added(id, &text, bad);
                }
                Event::Msg(id, m) => {
                    let mixer = matches!(m["cmd"].as_str(), Some("strip" | "bus" | "profile" | "mixer_reset"));
                    if mixer && self.settings_saved.is_none() {
                        mix(mixed.get_or_insert_with(|| self.prefs.engine.clone()), &m);
                        continue;
                    }
                    self.remote_mixed(mixed.take(), now);
                    // what the stage would say about it goes to that phone too
                    let before = self.toast.take();
                    self.remote.undo = Value::Null;
                    if mixer {
                        self.toast(now, t(SETTINGS_OPEN));
                    } else {
                        self.remote_cmd(id, &m, now);
                    }
                    match &self.toast {
                        Some((text, _)) => {
                            if let Some(c) = self.remote.clients.iter().find(|c| c.id == id) {
                                c.send(&json!({"t": "say", "text": text, "undo": self.remote.undo}));
                            }
                        }
                        None => self.toast = before,
                    }
                }
            }
        }
        self.remote_mixed(mixed, now);
        if !self.remote.clients.is_empty() && (busy || now >= self.remote.next) {
            self.remote.next = now + 0.25;
            for (kind, v) in [("state", self.remote_state()), ("queue", self.remote_queue()), ("mixer", self.remote_mixer()), ("rhythms", self.remote_rhythms()), ("channels", self.remote_channels()), ("genres", remote_genres())] {
                let text = v.to_string();
                for c in &mut self.remote.clients {
                    c.update(kind, &text);
                }
            }
        }
    }

    fn remote_mixed(&mut self, cfg: Option<EngineCfg>, now: f64) {
        if let Some(cfg) = cfg.filter(|c| *c != self.prefs.engine) {
            let dev = self.prefs.audio_device.clone();
            self.apply_sound(crate::fx_ui::Action::Tweak, cfg, dev, now);
        }
    }

    fn remote_results(&mut self, id: u64, seq: i64, songs: Vec<Song>, note: &str) {
        let Some(c) = self.remote.clients.iter_mut().find(|c| c.id == id && c.results.0 <= seq) else { return };
        c.send(&json!({"t": "songs", "seq": seq, "songs": songs.iter().map(song_json).collect::<Vec<_>>(), "note": note}));
        c.results = (seq, songs);
    }

    /// How adding a channel went.
    fn remote_added(&self, id: u64, text: &str, bad: bool) {
        if let Some(c) = self.remote.clients.iter().find(|c| c.id == id) {
            c.send(&json!({"t": "channel", "text": text, "bad": bad}));
        }
    }

    /// `None`: a command that does not fit (an older or newer phone app); nothing happens.
    fn remote_cmd(&mut self, id: u64, m: &Value, now: f64) -> Option<()> {
        let cmd = m["cmd"].as_str()?;
        if self.settings_saved.is_some() && matches!(cmd, "song_profile" | "profile_at" | "rhythm" | "medley_bpm") {
            // these save the preferences, which are an unsaved draft now
            self.toast(now, t(SETTINGS_OPEN));
            return None;
        }
        let int = |k: &str| m[k].as_i64();
        match cmd {
            "search" => {
                let (seq, q) = (int("seq")?, m["q"].as_str()?.trim().to_string());
                let mode = match m["mode"].as_str()? {
                    "code" => Mode::Code,
                    "title" => Mode::Title,
                    "artist" => Mode::Artist,
                    "youtube" if !self.prefs.yt_enabled => {
                        self.remote_results(id, seq, Vec::new(), t(YT_OFF));
                        return None;
                    }
                    "youtube" => {
                        let (channels, verified) = (self.prefs.yt_channels.clone(), self.prefs.yt_verified);
                        // "in": only this channel
                        let one = m["in"].as_str().filter(|_| !crate::youtube::is_link(&q)).map(|name| channels.iter().find(|c| c.name == name).cloned());
                        let songs = move || match one {
                            None => crate::youtube::find(&q, &channels, verified),
                            Some(None) => Err(t("ช่องนี้ไม่อยู่ในรายการแล้ว").into()),
                            Some(Some(c)) => crate::youtube::search_in(&q, &c).and_then(|s| if s.is_empty() { Err(t("ไม่พบคาราโอเกะเพลงนี้ในช่องนี้").into()) } else { Ok(s) }),
                        };
                        self.remote.server.as_ref()?.later(move || Event::Found(id, seq, songs()));
                        return None;
                    }
                    _ => Mode::All,
                };
                let songs = library::search_ranked(&self.db, &q, mode, RESULTS, &self.prefs.search_order, m["genre"].as_str().unwrap_or_default());
                self.remote_results(id, seq, songs, "");
            }
            "channel_add" if self.settings_saved.is_some() => self.remote_added(id, t(SETTINGS_OPEN), true),
            "channel_add" => {
                let link = m["link"].as_str()?.to_string();
                self.remote.server.as_ref()?.later(move || Event::Channel(id, crate::youtube::channel(&link)));
            }
            "add" => {
                let results = &self.remote.clients.iter().find(|c| c.id == id)?.results;
                let mut s = results.1.get(usize::try_from(int("i")?).ok()?).filter(|_| results.0 == m["seq"])?.clone();
                s.transpose = int("key").unwrap_or(0).clamp(-12, 12) as i32;
                self.toast(now, format!("{}: {}", t("เพิ่มเข้าคิว"), named(&s)));
                let undo = |i: usize| json!({"cmd": "remove", "i": i, "of": s.title});
                self.remote.undo = match m["at"].as_str() {
                    _ if self.now.is_none() => Value::Null, // it plays at once
                    Some("now") => Value::Null,
                    Some("next") => undo(0),
                    _ => undo(self.queue.len()),
                };
                match m["at"].as_str() {
                    Some("now") => {
                        self.queue.insert(0, s);
                        self.skip();
                    }
                    Some("next") if self.now.is_some() => self.queue.insert(0, s),
                    _ => self.enqueue(s),
                }
            }
            "remove" | "move" | "play_at" | "key_at" | "profile_at" | "cut" | "cut_info" => {
                let Some(i) = place(m, self.queue.len(), |i| self.queue[i].title.clone()) else {
                    self.toast(now, t("คิวเปลี่ยนไปแล้ว ลองอีกครั้ง"));
                    return None;
                };
                match cmd {
                    "remove" => {
                        let s = self.queue.remove(i);
                        self.toast(now, format!("{}: {}", t("เอาออกจากคิวแล้ว"), named(&s)));
                        self.remote.clients.iter_mut().find(|c| c.id == id)?.removed = Some((i, s));
                        self.remote.undo = json!({"cmd": "restore"});
                    }
                    "move" => {
                        let to = usize::try_from(int("to")?).ok()?.min(self.queue.len() - 1);
                        let s = self.queue.remove(i);
                        self.queue.insert(to, s);
                    }
                    "play_at" => {
                        let s = self.queue.remove(i);
                        self.queue.insert(0, s);
                        self.skip();
                    }
                    "key_at" => self.queue[i].transpose = int("key")?.clamp(-12, 12) as i32,
                    "profile_at" => {
                        let to = usize::try_from(int("to")?).ok()?;
                        let cfg = &self.prefs.engine;
                        if library::is_media(&self.queue[i]) || to >= cfg.profiles.len() || m["profile"].as_str()? != crate::mixer_ui::profile_name(cfg, to) {
                            return None;
                        }
                        let path = self.queue[i].path.clone();
                        self.tie_profile(&path, Some(to), now);
                    }
                    _ => {
                        let Some((mut a, mut b, bars)) = self.medley_cut(&self.queue[i]) else {
                            self.toast(now, t("ตัดช่วงได้เฉพาะเพลง MIDI"));
                            return None;
                        };
                        if cmd == "cut" {
                            a = u32::try_from(int("a")?).ok()?.min(bars - 1);
                            b = u32::try_from(int("b")?).ok()?.clamp(a + 1, bars);
                            self.queue[i].cut = Some((a, b));
                        }
                        let c = self.remote.clients.iter().find(|c| c.id == id)?;
                        c.send(&json!({"t": "cut", "i": i, "of": m["of"], "a": a, "b": b, "bars": bars}));
                    }
                }
            }
            "restore" => {
                let (i, s) = self.remote.clients.iter_mut().find(|c| c.id == id)?.removed.take()?;
                self.toast(now, format!("{}: {}", t("ใส่กลับในคิวแล้ว"), named(&s)));
                self.queue.insert(i.min(self.queue.len()), s);
            }
            "toggle" if self.now.is_none() => self.play_next(),
            "toggle" => self.toggle_pause(),
            "stop" => self.stop(),
            "next" => self.skip(),
            "prev" => self.play_previous(),
            "restart" => self.restart(),
            "seek" if self.now.is_some() => self.seek_to(m["to"].as_f64()?.clamp(0.0, 1.0) as f32),
            "volume" => {
                self.volume = int("v")?.clamp(0, 150) as f32 / 100.0;
                self.apply_volume();
            }
            "key" => {
                self.change_song_key(int("d")?.clamp(-12, 12) as i32);
            }
            "tempo" => {
                // without `d`: back to the song's own
                let back = || match &self.media {
                    Some(m) => (1.0 - m.speed) / 0.05,
                    None => -self.with_player(|p| p.bpm_add).unwrap_or(0.0),
                };
                let d = int("d").map_or_else(back, |d| d.clamp(-20, 20) as f64);
                self.change_tempo(d);
            }
            "vocal" => match int("level") {
                Some(level) => self.set_vocal(level.clamp(0, 100) as u8, now),
                None => self.toggle_vocal(now),
            },
            "medley" => {
                if self.medley != m["on"].as_bool()? {
                    self.toggle_medley(now);
                }
            }
            "medley_bpm" => {
                self.prefs.medley_bpm = (int("v")? as f64).clamp(40.0, 240.0);
                self.prefs.save(&self.db);
            }
            "rhythm" => {
                if !m["i"].is_null() {
                    self.prefs.rhythm = place(m, self.prefs.rhythms.len(), |i| self.prefs.rhythms[i].name.clone())?;
                }
                self.prefs.rhythm_on = m["on"].as_bool()?;
                self.prefs.save(&self.db);
            }
            "fill" => self.play_fill(usize::try_from(int("n")?).ok().filter(|&n| n < crate::rhythm::FILLS)?, now),
            "solo" => self.toggle_solo(now),
            // the playing song goes with this profile from now on
            "song_profile" => {
                let path = self.now.as_ref().filter(|n| !library::is_media(&n.song))?.song.path.clone();
                let mut cfg = self.prefs.engine.clone();
                let i = place(m, cfg.profiles.len(), |i| crate::mixer_ui::profile_name(&cfg, i))?;
                library::set_song_profile(&self.db, &path, &cfg.profiles[i].name);
                cfg.set_profile(i);
                self.remote_mixed(Some(cfg), now);
            }
            _ => {}
        }
        Some(())
    }

    fn remote_state(&self) -> Value {
        let (playing, elapsed, duration, key, speed, bpm) = match &self.media {
            Some(m) => (m.playing(), m.elapsed(), m.duration(), m.transpose, m.speed, 0.0),
            None => self.with_player(|p| (p.playing, p.elapsed, p.duration(), p.transpose, p.bpm_add, p.bpm())).unwrap_or_default(),
        };
        let vocal = match &self.media {
            Some(Media { vocal: Some(level), .. }) => format!("{level}%"),
            Some(m) if m.tracks.len() > 1 => format!("{} {}/{}", t("แทร็ก"), m.track, m.tracks.len()),
            Some(m) => side_label(m.side).to_string(),
            None => (if self.vocal_off { t("ปิด") } else { t("เปิด") }).to_string(),
        };
        json!({
            "t": "state",
            "song": self.now.as_ref().map(|n| song_json(&n.song)),
            "playing": playing,
            "elapsed": elapsed.max(0.0) as u64,
            "duration": duration.max(0.0) as u64,
            "key": key,
            "tempo": self.tempo_label(speed, bpm).trim_start_matches(t("เทมโป")).trim(),
            "tempo_changed": (speed - if self.media.is_some() { 1.0 } else { 0.0 }).abs() > 0.001,
            "vocal": vocal,
            // MIDI: just on or off; the others have sides, tracks or a level
            "vocal_on": self.media.is_none().then_some(!self.vocal_off),
            "vocal_level": self.media.as_ref().and_then(|m| m.vocal),
            "volume": percent(self.volume),
            "medley": self.medley,
            "medley_bpm": self.prefs.medley_bpm.round() as i64,
            "fill": self.with_player(|p| p.can_fill()).unwrap_or(false),
            "solo": self.preview == Some(Preview::Rhythm),
            "youtube": self.prefs.yt_enabled,
        })
    }

    /// The mixer profile a MIDI song plays with, tied to it or by its genre (0 = the default one); MP3 and video have none.
    fn tied_profile(&self, s: &Song) -> Option<usize> {
        let name = (!library::is_media(s)).then(|| self.profile_for(&s.path))?;
        Some(self.prefs.engine.profiles.iter().skip(1).position(|p| p.name == name).map_or(0, |i| i + 1))
    }

    fn remote_queue(&self) -> Value {
        let songs = self.queue.iter().map(|s| {
            let mut j = song_json(s);
            j["profile"] = json!(self.tied_profile(s));
            j
        });
        json!({"t": "queue", "songs": songs.collect::<Vec<_>>()})
    }

    fn remote_mixer(&self) -> Value {
        let cfg = &self.prefs.engine;
        json!({
            "t": "mixer",
            "profiles": (0..cfg.profiles.len()).map(|i| crate::mixer_ui::profile_name(cfg, i)).collect::<Vec<_>>(),
            "profile": cfg.profile,
            "song_profile": self.now.as_ref().and_then(|n| self.tied_profile(&n.song)),
            "keep": self.prefs.synth_keep,
            "groups": cfg.groups.iter().enumerate().map(|(i, g)| json!({
                "name": g.name, "drum": g.drum, "gain": percent(g.strip.gain), "mute": g.strip.mute, "solo": g.strip.solo,
                "sound": Some(crate::mixer_ui::patch_label(cfg, i)).filter(|p| p.1).map_or(String::new(), |p| p.0),
                "member": g.members.first(),
            })).collect::<Vec<_>>(),
            "buses": cfg.buses.iter().map(|b| json!({"name": b.name, "gain": percent(b.gain)})).collect::<Vec<_>>(),
        })
    }

    fn remote_rhythms(&self) -> Value {
        let r = &self.prefs.rhythms;
        json!({"t": "rhythms", "on": self.prefs.rhythm_on, "i": self.prefs.rhythm, "names": r.iter().map(|r| &r.name).collect::<Vec<_>>()})
    }

    fn remote_channels(&self) -> Value {
        // "pick": a search can be for one of them
        json!({"t": "channels", "pick": true, "names": self.prefs.yt_channels.iter().map(|c| &c.name).collect::<Vec<_>>()})
    }

    /// Settings › Remote.
    pub(super) fn page_remote(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.prefs.remote, t("ควบคุมจากมือถือ Android ได้"));
        theme::help(ui, t("ค้นหาเพลง จัดคิว ปรับซินธ์มิกเซอร์ และเมดเลย์จากแอป Ultra Karaoke Remote มือถือต้องอยู่ Wi-Fi เดียวกับเครื่องนี้"));
        theme::help(ui, t("ข้อมูลไม่ได้เข้ารหัส ใช้กับเครือข่ายในบ้านหรือที่ไว้ใจได้เท่านั้น"));
        ui.add_space(8.0);
        if !self.remote.error.is_empty() {
            ui.label(RichText::new(&self.remote.error).color(theme::DANGER));
        }
        if !self.prefs.remote {
            return;
        }
        if self.remote.pin.as_ref() != Some(&self.prefs.remote_pin) {
            theme::help(ui, t("กด บันทึก เพื่อเริ่มใช้"));
            return;
        }
        theme::section(ui, "PIN");
        ui.label(RichText::new(&self.prefs.remote_pin).size(40.0).strong().color(theme::GOLD));
        if ui.button(t("เปลี่ยน PIN")).on_hover_text(t("มือถือที่เคยเชื่อมต่อต้องใส่ PIN ใหม่")).clicked() {
            self.prefs.remote_pin = remote::new_pin();
        }
        if let Some(ip) = remote::local_ip() {
            theme::section(ui, t("ที่อยู่ของเครื่องนี้"));
            ui.label(RichText::new(ip).size(20.0));
            theme::help(ui, t("ใส่ในแอปเมื่อแอปหาเครื่องนี้ไม่เจอเอง"));
        }
        theme::section(ui, t("มือถือที่เชื่อมต่ออยู่"));
        if self.remote.clients.is_empty() {
            theme::help(ui, t("ยังไม่มี"));
        }
        for c in &self.remote.clients {
            ui.label(&c.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_commands() {
        let mut cfg = EngineCfg::default();
        let name = cfg.groups[3].name.clone();
        assert!(mix(&mut cfg, &json!({"cmd": "strip", "i": 3, "of": name, "gain": 999, "mute": true})));
        assert!(cfg.groups[3].strip.gain == 1.5 && cfg.groups[3].strip.mute && !cfg.groups[3].strip.solo);
        // another profile's strips meanwhile, a bad place, not a mixer command
        for m in [json!({"cmd": "strip", "i": 3, "of": "x", "mute": false}), json!({"cmd": "strip", "i": 999, "of": name}), json!({"cmd": "strip", "i": -1, "of": name}), json!({"cmd": "next"}), json!([])] {
            assert!(!mix(&mut cfg, &m), "{m}");
        }
        assert!(cfg.groups[3].strip.mute);
        cfg.add_profile("ลูกทุ่ง".into());
        assert!(mix(&mut cfg, &json!({"cmd": "profile", "i": 0, "of": t(crate::engine::DEFAULT_PROFILE)})) && cfg.profile == 0);
        assert!(mix(&mut cfg, &json!({"cmd": "mixer_reset"})) && !cfg.groups[3].strip.mute && cfg.groups[3].strip.gain == 1.0);
        assert!(mix(&mut cfg, &json!({"cmd": "bus", "i": 0, "of": "Main", "gain": 50})) && cfg.buses[0].gain == 0.5);
    }
}
