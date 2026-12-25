//! Keeps YouTube songs on disk while they play or wait in the queue, and the settings page for them.

use super::*;
use crate::library::{CodeProblem, Place};
use crate::{theme, ytcache};
use egui::RichText;

/// Songs of the queue fetched ahead.
const AHEAD: usize = 3;

pub(super) struct Job {
    song: Song,
    id: String,
    child: std::process::Child,
}

/// The "save to the library" dialog.
pub(super) struct Save {
    /// Its code may be a template (`YT######`).
    song: Song,
    /// The code that template gives now; `None` if it cannot be used.
    next: Option<String>,
    root: String,
    /// The title on YouTube; `song` has names guessed from it.
    clip: String,
    /// Link and id of a video that is not in the cache: it is downloaded.
    url: Option<(String, String)>,
}

/// The "add from YouTube" dialog of the song list.
pub(super) struct Finder {
    text: String,
    found: Vec<Song>,
    /// `found` are songs played before, not the result of a search.
    recent: bool,
    rx: Option<std::sync::mpsc::Receiver<Result<Vec<Song>, String>>>,
    note: String,
}

/// The code a song gets: its own, or the next one of its template.
fn code_of(db: &rusqlite::Connection, song: &Song, root: &str) -> Option<String> {
    if !song.code.contains('#') {
        return Some(song.code.clone());
    }
    let mut s = song.clone();
    library::fill_codes(db, &song.code, std::iter::once(&mut s), &Place::Copy(root.into()), &Default::default()).then_some(s.code)
}

fn gb(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1000.0) }
}

impl App {
    /// The playing and the next YouTube songs.
    fn cache_wanted(&self) -> Vec<Song> {
        self.now.iter().map(|n| &n.song).chain(self.queue.iter().take(AHEAD)).filter(|s| ytcache::video_id(s).is_some()).cloned().collect()
    }

    /// Every frame: take in a finished download and start the next.
    pub(super) fn poll_cache(&mut self, now: f64) {
        if let Some(job) = &mut self.cache_job {
            let Ok(Some(status)) = job.child.try_wait() else { return };
            let mut job = self.cache_job.take().unwrap();
            let added = if status.success() { ytcache::add(&self.db, &ytcache::dir(), &job.id, &job.song) } else { Err(crate::youtube::error_of(&mut job.child)) };
            match added {
                Ok(()) => self.trim_cache(),
                Err(e) => {
                    self.cache_failed.insert(job.id);
                    self.toast(now, format!("{}: {e}", t("เก็บเพลงจาก YouTube ไว้ในเครื่องไม่สำเร็จ")));
                }
            }
        }
        // while the settings are open `prefs` is only a draft
        if !self.prefs.yt_cache || self.settings_saved.is_some() {
            return;
        }
        let dir = ytcache::dir();
        let next = self.cache_wanted().into_iter().find(|s| ytcache::video_id(s).is_some_and(|id| !self.cache_failed.contains(id) && ytcache::find(&self.db, &dir, id).is_none()));
        let Some(song) = next else { return };
        let id = ytcache::video_id(&song).unwrap_or_default().to_string();
        match crate::youtube::download(&song.path, &dir, &id) {
            Ok(child) => self.cache_job = Some(Job { song, id, child }),
            Err(e) => {
                self.cache_failed.insert(id);
                self.toast(now, e);
            }
        }
    }

    pub(super) fn trim_cache(&self) {
        let keep: Vec<String> = self.cache_wanted().iter().filter_map(ytcache::video_id).map(str::to_string).collect();
        ytcache::trim(&self.db, &ytcache::dir(), u64::from(self.prefs.yt_cache_gb) * 1_000_000_000, &keep);
    }

    pub(super) fn stop_cache(&mut self) {
        if let Some(mut job) = self.cache_job.take() {
            crate::youtube::stop(&mut job.child);
        }
    }

    /// Where to play a song from: the kept file of a YouTube song, if there is one.
    pub(super) fn media_path(&self, song: &Song) -> String {
        let kept = ytcache::video_id(song).and_then(|id| {
            let f = ytcache::find(&self.db, &ytcache::dir(), id)?;
            ytcache::played(&self.db, id);
            Some(f.to_string_lossy().into_owned())
        });
        kept.unwrap_or_else(|| song.path.clone())
    }

    /// The cache part of Settings › Search. The list is not part of the settings draft: what is removed is gone.
    pub(super) fn page_cache(&mut self, ui: &mut egui::Ui) {
        let kept = ytcache::list(&self.db);
        ui.checkbox(&mut self.prefs.yt_cache, t("เก็บเพลงจาก YouTube ไว้ในเครื่อง"));
        theme::help(ui, t("เพลงที่เล่นและ 3 เพลงถัดไปในคิวจะถูกเก็บไว้ ครั้งต่อไปเล่นได้ทันทีโดยไม่ต้องต่อเน็ต ต้องมี ffmpeg และ yt-dlp"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(t("ใช้พื้นที่ไม่เกิน"));
            ui.add_enabled(self.prefs.yt_cache, egui::Slider::new(&mut self.prefs.yt_cache_gb, 1..=200).logarithmic(true).suffix(" GB"));
            // a 1080p song takes about 100 MB
            theme::help(ui, &format!("({} {} {})  {} {}", t("ประมาณ"), super::settings::thousands(self.prefs.yt_cache_gb as usize * 10), t("เพลง"), t("ใช้อยู่"), gb(kept.iter().map(|c| c.size).sum())));
        });
        theme::help(ui, t("เมื่อเต็ม เพลงที่ไม่ได้เล่นนานที่สุดจะถูกลบก่อน เพลงที่บันทึกลงคลังแล้วไม่ถูกลบ"));
        if let Some(job) = &self.cache_job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.add(egui::Label::new(format!("{} {}", t("กำลังเก็บ"), job.song.title)).truncate());
            });
        }
        let (remove, _) = self.list_bar(ui, Pick::Cache, kept.len());
        if kept.is_empty() {
            theme::help(ui, t("ยังไม่มีเพลงที่เก็บไว้"));
            return;
        }
        let mut save = None;
        let busy = self.adding.is_some() || self.scan.is_some();
        self.rows.table(ui, kept.len(), &[t("คลิป"), t("ขนาดไฟล์"), t("คลังเพลง")], |i, col, ui| {
            let c = &kept[i];
            match col {
                0 => _ = ui.add(egui::Label::new(RichText::new(&c.title).strong()).truncate()).on_hover_text(format!("{}\n{}", c.title, c.channel)),
                1 => _ = ui.label(RichText::new(gb(c.size)).color(theme::MUTED)),
                _ => {
                    if ui.add_enabled(!busy, egui::Button::new(t("บันทึกลงคลัง…"))).on_disabled_hover_text(t("กำลังเพิ่มเพลง รอให้เสร็จก่อน")).clicked() {
                        save = Some(i);
                    }
                }
            }
        });
        if let Some(c) = save.map(|i| &kept[i]) {
            self.ask_save(&crate::youtube::song_of(&c.id, &c.title, &c.channel));
        }
        if remove {
            let now = ui.input(|i| i.time);
            for i in std::mem::take(&mut self.rows.picked) {
                if let Err(e) = ytcache::remove(&self.db, &ytcache::dir(), &kept[i].id) {
                    self.toast(now, format!("{}: {e}", t("ลบไม่สำเร็จ")));
                }
            }
        }
    }

    /// Ask under which code and names to keep a YouTube video in the library.
    fn ask_save(&mut self, video: &Song) {
        let Some(id) = ytcache::video_id(video) else { return };
        let (title, artist) = ytcache::names(&video.title);
        let root = self.dirs_vec().into_iter().find(|d| Path::new(d).is_dir()).unwrap_or_default();
        let (path, url) = match ytcache::find(&self.db, &ytcache::dir(), id) {
            Some(f) => (f.to_string_lossy().into_owned(), None),
            None => ("youtube.mkv".into(), Some((video.path.clone(), id.to_string()))), // only its extension counts
        };
        let song = Song { kind: "VIDEO".into(), code: "YT#####".into(), title, artist, path, ..Default::default() };
        let next = code_of(&self.db, &song, &root);
        self.cache_save = Some(Save { song, next, root, clip: video.title.clone(), url });
    }

    pub(super) fn open_finder(&mut self) {
        let cached = ytcache::list(&self.db).into_iter().map(|c| crate::youtube::song_of(&c.id, &c.title, &c.channel));
        let mut found: Vec<Song> = Vec::new();
        for s in self.now.iter().map(|n| &n.song).chain(self.history.iter().rev()).chain(&self.queue).cloned().chain(cached) {
            if ytcache::video_id(&s).is_some() && found.iter().all(|f| f.path != s.path) {
                found.push(s);
            }
        }
        self.finder = Some(Finder { text: String::new(), found, recent: true, rx: None, note: String::new() });
    }

    /// Find a video by name or link; picking one asks for its code.
    fn finder_dialog(&mut self, ctx: &egui::Context) {
        if self.cache_save.is_some() {
            return; // back here when that one is cancelled
        }
        let Some(f) = &mut self.finder else { return };
        let (mut go, mut cancel, mut picked) = (false, false, None);
        let mut focus = f.text.is_empty();
        if let Some(r) = f.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            f.rx = None;
            focus = true;
            match r {
                Ok(v) if v.is_empty() => f.note = t("ไม่พบคาราโอเกะ official ของเพลงนี้ ลองใส่ชื่อศิลปินด้วย หรือวางลิงก์คลิป").into(),
                Ok(v) if crate::youtube::is_link(&f.text) => picked = v.into_iter().next(), // nothing to choose from
                Ok(v) => f.found = v,
                Err(e) => f.note = e,
            }
        }
        let dir = ytcache::dir();
        let r = manage::add_modal("yt-finder").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 80.0).min(700.0));
            ui.label(RichText::new(t("เพิ่มจาก YouTube")).size(18.0).strong());
            theme::help(ui, t("ค้นหาคลิปแล้วเก็บเป็นเพลงในคลัง ถ้ามีในแคชจะใช้ไฟล์นั้น ไม่ต้องโหลดใหม่"));
            ui.horizontal(|ui| {
                let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
                let field = ui.add_enabled(f.rx.is_none(), egui::TextEdit::singleline(&mut f.text).layouter(&mut layout).hint_text(t("ชื่อเพลง หรือลิงก์คลิป")).desired_width(ui.available_width() - 68.0));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if focus && ui.memory(|m| m.focused().is_none()) {
                    field.request_focus();
                }
                let ready = f.rx.is_none() && !f.text.trim().is_empty();
                go = ui.add_enabled(ready, egui::Button::new(t("ค้นหา"))).clicked() || ready && enter;
            });
            ui.add_space(4.0);
            // one line above the list in every state, and a list of fixed height: nothing jumps while searching
            if f.rx.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t("กำลังค้นใน YouTube…"));
                });
            } else if !f.note.is_empty() {
                ui.label(RichText::new(&f.note).color(theme::DANGER));
            } else if f.found.is_empty() {
                ui.label(RichText::new(t("พิมพ์ชื่อเพลงแล้วกด Enter หรือวางลิงก์จาก YouTube")).color(theme::MUTED));
            } else {
                let title = if f.recent { t("เล่นล่าสุดและในแคช").into() } else { format!("{} {} {}", t("พบ"), f.found.len(), t("คลิป")) };
                ui.label(RichText::new(title).color(theme::GOLD));
            }
            let height = (ctx.content_rect().height() - 320.0).clamp(120.0, 400.0);
            egui::ScrollArea::vertical().max_height(height).auto_shrink(false).show(ui, |ui| {
                for s in &f.found {
                    let kept = ytcache::video_id(s).is_some_and(|id| ytcache::find(&self.db, &dir, id).is_some());
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 34.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kept {
                            theme::badge(ui, t("อยู่ในแคช"), theme::OK);
                        }
                        let button = egui::Button::new(&s.title).truncate().right_text(RichText::new(&s.artist).color(theme::MUTED).size(14.0));
                        if ui.add_sized([ui.available_width(), 32.0], button).on_hover_text(&s.title).clicked() {
                            picked = Some(s.clone());
                        }
                    });
                }
            });
            ui.add_space(8.0);
            cancel = ui.button(t("ปิดหน้าต่าง")).clicked();
        });
        if go {
            let (tx, rx) = std::sync::mpsc::channel();
            let (text, channels, verified) = (f.text.trim().to_string(), self.prefs.yt_channels.clone(), self.prefs.yt_verified);
            std::thread::spawn(move || {
                let _ = tx.send(crate::youtube::find(&text, &channels, verified));
            });
            *f = Finder { text: std::mem::take(&mut f.text), found: Vec::new(), recent: false, rx: Some(rx), note: String::new() };
        }
        if let Some(s) = picked {
            self.ask_save(&s);
        } else if cancel || r.should_close() {
            self.finder = None;
        }
    }

    pub(super) fn youtube_dialogs(&mut self, ctx: &egui::Context) {
        self.finder_dialog(ctx);
        self.cache_save_dialog(ctx);
    }

    /// A video becomes a song of the library: its code, names, and a file in a song folder.
    fn cache_save_dialog(&mut self, ctx: &egui::Context) {
        let roots: Vec<String> = self.dirs_vec().into_iter().filter(|d| Path::new(d).is_dir()).collect();
        let Some(Save { song, next, root, clip, url }) = &mut self.cache_save else { return };
        let back = self.finder.is_some();
        let (mut go, mut cancel) = (false, false);
        let r = manage::add_modal("cache-save").show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new(t("บันทึกลงคลังเพลง")).size(18.0).strong());
            theme::help(ui, if url.is_some() { t("จะโหลดคลิปจาก YouTube แล้วเก็บลงคลัง") } else { t("ใช้ไฟล์ที่อยู่ในแคช") });
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(clip.as_str()).color(theme::GOLD)).truncate()).on_hover_text(clip.as_str());
            ui.add_space(6.0);
            let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
            let (mut enter, mut changed) = (false, false);
            egui::Grid::new("cache-save").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label(t("รหัสเพลง"));
                let code = ui.add(egui::TextEdit::singleline(&mut song.code).layouter(&mut layout).desired_width(180.0));
                enter = code.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                changed |= code.changed();
                if ui.memory(|m| m.focused().is_none()) && (song.code.is_empty() || song.code.contains('#')) {
                    code.request_focus();
                }
                ui.end_row();
                for (label, text) in [(t("ชื่อเพลง"), &mut song.title), (t("ศิลปิน"), &mut song.artist)] {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(text).layouter(&mut layout).desired_width(360.0));
                    ui.end_row();
                }
                ui.label("");
                if ui.button(t("สลับชื่อเพลงกับศิลปิน")).clicked() {
                    std::mem::swap(&mut song.title, &mut song.artist);
                }
                ui.end_row();
                if roots.len() > 1 {
                    ui.label(t("โฟลเดอร์เพลง"));
                    egui::ComboBox::from_id_salt("cache-root").width(360.0).truncate().selected_text(root.as_str()).show_ui(ui, |ui| {
                        for r in &roots {
                            changed |= ui.selectable_value(root, r.clone(), r).changed();
                        }
                    });
                    ui.end_row();
                }
            });
            if changed {
                *next = code_of(&self.db, song, root); // reads the library: not on every frame
            }
            let template = song.code.contains('#');
            let problem = if roots.is_empty() {
                Some(t("ยังไม่มีโฟลเดอร์เพลง เพิ่มได้ที่ F12 › คลังเพลง").to_string())
            } else if template {
                next.is_none().then(|| t("รูปแบบรหัสต้องมี # ติดกันชุดเดียว ไม่เกิน 9 ตัว เช่น YT######").to_string())
            } else {
                library::code_problem(&self.db, song, &Place::Copy(root.as_str().into())).map(|p| match p {
                    CodeProblem::Invalid if song.code.is_empty() => t("ใส่รหัสเพลงที่จะใช้ค้นหา").to_string(),
                    CodeProblem::Invalid => t("รหัสว่างหรือมีอักขระที่ใช้ไม่ได้").to_string(),
                    CodeProblem::Used(title) => format!("{}: {title}", t("ซ้ำกับเพลงในคลัง")),
                    CodeProblem::FileExists => t("มีไฟล์ชื่อนี้ในคลังแล้ว").to_string(),
                })
            };
            let color = if song.code.is_empty() && !roots.is_empty() { theme::MUTED } else { theme::DANGER };
            match (&problem, &*next) {
                (None, Some(code)) if template => ui.label(RichText::new(format!("{}: {code}", t("จะได้รหัส"))).color(theme::OK)),
                _ => ui.label(RichText::new(problem.as_deref().unwrap_or(" ")).color(color)),
            };
            ui.add_space(6.0);
            let ready = problem.is_none() && !song.title.trim().is_empty();
            ui.horizontal(|ui| {
                go = ui.add_enabled(ready, egui::Button::new(RichText::new(if url.is_some() { t("โหลดและบันทึก") } else { t("บันทึก") }).color(Color32::WHITE).strong()).fill(theme::ACCENT)).clicked() || ready && enter;
                cancel = ui.button(if back { t("ย้อนกลับ") } else { t("ยกเลิก") }).clicked();
            });
        });
        if go && let Some(Save { mut song, root, url, .. }) = self.cache_save.take() {
            self.finder = None;
            if song.code.contains('#') {
                let Some(code) = code_of(&self.db, &song, &root) else { return };
                song.code = code;
            }
            song.title = song.title.trim().into();
            song.artist = song.artist.trim().into();
            self.add_video(song, root.into(), url);
        } else if cancel || r.should_close() {
            self.cache_save = None;
        }
    }
}
