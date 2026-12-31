//! Dialogs of packages (`crate::package`): choose what goes into one, look into one before installing
//! it, progress, and how it went.

use super::*;
use crate::package::{self, Contents, Here, Job, Options, Same};
use crate::theme;
use egui::RichText;

pub(super) enum Pack {
    Make(Make),
    Open(Contents, Options),
    Work(Arc<Job>, Work),
    Done(Report),
}

pub(super) struct Report {
    heading: &'static str,
    /// The package that was made.
    file: Option<PathBuf>,
    /// With whether each tells of a failure.
    lines: Vec<(String, bool)>,
}

pub(super) enum Work {
    /// With the options chosen before, when it is read again for another folder.
    Read(std::thread::JoinHandle<Result<Contents, String>>, Options),
    Export(PathBuf, std::thread::JoinHandle<Result<package::Made, String>>),
    Install(std::thread::JoinHandle<Result<package::Installed, String>>),
}

#[derive(Default)]
pub(super) struct Make {
    songs: Vec<Song>,
    /// The songs are those of the queue, which can be left out.
    queue: bool,
    with_songs: bool,
    /// About how many bytes the songs are.
    size: u64,
    /// Ticked profiles.
    picked: Vec<bool>,
    /// The SoundFonts these need.
    fonts: Vec<(PathBuf, Option<u64>)>,
}

impl Make {
    fn which(&self) -> Vec<usize> {
        (0..self.picked.len()).filter(|&i| self.picked[i]).collect()
    }
}

fn mb(bytes: u64) -> String {
    if bytes < 1_000_000 { format!("{} KB", bytes.div_ceil(1000)) } else { format!("{} MB", settings::thousands((bytes / 1_000_000) as usize)) }
}

/// "30 songs", or only the number after an English label.
fn count(n: usize, unit: &'static str) -> String {
    if crate::i18n::english() { settings::thousands(n) } else { format!("{} {unit}", settings::thousands(n)) }
}

/// What a package holds or adds, in one line.
fn summary(songs: usize, profiles: usize, bytes: u64) -> String {
    let n = settings::thousands;
    let mut s: Vec<String> = [(songs, t("เพลง")), (profiles, t("โปรไฟล์มิกเซอร์"))].into_iter().filter(|x| x.0 > 0).map(|(k, unit)| format!("{} {}", n(k), unit.to_lowercase())).collect();
    if bytes > 0 {
        s.push(format!("{} {}", t("ประมาณ"), mb(bytes)));
    }
    s.join(", ")
}

/// Show a file in the file manager.
fn show_file(f: &Path) {
    let dir = f.parent().unwrap_or(f);
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    if let Ok(mut child) = std::process::Command::new(opener).arg(dir).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(18.0).strong());
    ui.add_space(4.0);
}

fn main_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(theme::ACCENT)
}

impl App {
    /// The mixer as it is saved: with the settings window open `prefs` is its draft.
    fn saved_mixer(&self) -> (&EngineCfg, &str) {
        self.settings_saved.as_ref().map_or((&self.prefs.engine, &self.sf_path), |(p, sf, _)| (&p.engine, sf))
    }

    /// Nothing else is changing the library.
    pub(super) fn can_pack(&self) -> bool {
        self.scan.is_none() && self.adding.is_none() && self.cache_job.is_none()
    }

    /// Ask what goes into a new package: these songs, or with none the queue's.
    pub(super) fn ask_package(&mut self, songs: Vec<Song>) {
        let queue = songs.is_empty();
        let mut songs = if queue { self.queue.clone() } else { songs };
        let mut seen = std::collections::HashSet::new();
        songs.retain(|s| s.kind != "YOUTUBE" && seen.insert(s.path.clone()));
        let (cfg, main) = self.saved_mixer();
        // the profiles the chosen songs are tied to
        let tied: std::collections::HashSet<String> = if queue { Default::default() } else { songs.iter().map(|s| library::song_profile(&self.db, &s.path)).collect() };
        let size = songs.iter().filter(|s| library::is_media(s)).filter_map(|s| Path::new(&s.path).metadata().ok()).map(|m| m.len()).sum::<u64>() + songs.len() as u64 * package::SMALL;
        let mut make = Make { size, with_songs: !queue, queue, songs, picked: cfg.profiles.iter().map(|p| tied.contains(&p.name)).collect(), ..Default::default() };
        make.fonts = package::fonts(cfg, main, &make.which());
        self.pack = Some(Pack::Make(make));
    }

    pub(super) fn open_package(&mut self) {
        let Some(f) = rfd::FileDialog::new().add_filter("Ultra Karaoke package", &[package::EXT]).pick_file() else { return };
        self.start_read(f, library::home(&self.db), Options { profiles: Same::Rename, new_codes: true });
    }

    /// Compare a package with what is here and in `home`.
    fn start_read(&mut self, file: PathBuf, home: PathBuf, options: Options) {
        let job = Arc::new(Job::default());
        let (cfg, main) = self.saved_mixer();
        let (cfg, main, path, j) = (cfg.clone(), main.to_string(), self.db_path.clone(), job.clone());
        let work = std::thread::spawn(move || {
            let db = library::open(&path).map_err(|e| e.to_string())?;
            package::read(&db, &cfg, &main, &file, &home, &j)
        });
        self.pack = Some(Pack::Work(job, Work::Read(work, options)));
    }

    /// Choose the main folder, and put its songs in the library's folders.
    pub(super) fn pick_home(&mut self, now: f64) {
        if let Some(d) = rfd::FileDialog::new().set_directory(library::home(&self.db)).pick_folder() {
            self.set_home(Some(&d), now);
        }
    }

    /// `None` = back to the app's own. `false` = it cannot be used.
    pub(super) fn set_home(&mut self, to: Option<&Path>, now: f64) -> bool {
        let old = library::home_songs(&library::home(&self.db));
        if let Some(d) = to {
            library::make_layout(d);
            if !library::EXTREME_DIRS.iter().all(|x| d.join(x).is_dir()) {
                self.toast(now, format!("{}: {}", t("เขียนลงโฟลเดอร์นี้ไม่ได้"), d.display()));
                return false;
            }
        }
        library::set_setting(&self.db, "home_dir", &to.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());
        let new = library::home_songs(&library::home(&self.db));
        if new != old {
            let mut dirs = self.dirs_vec();
            // the folder before stays while it has songs in the library
            if !library::has_songs_in(&self.db, &old) {
                dirs.retain(|d| Path::new(d) != old);
            }
            if !library::covers(&dirs, &new) {
                dirs.insert(0, new.to_string_lossy().into_owned());
            }
            self.set_dirs(dirs);
        }
        true
    }

    /// Folders that songs can be copied into: the main one first, then the song folders.
    pub(super) fn roots(&self) -> Vec<String> {
        let home = library::home(&self.db);
        let songs = home.join("Songs");
        let mut roots: Vec<PathBuf> = library::chosen_home(&self.db).into_iter().collect();
        for d in self.dirs_vec() {
            // inside `Songs` there is no `Songs` again
            let d = if Path::new(&d) == songs { home.clone() } else { d.into() };
            if !roots.contains(&d) {
                roots.push(d);
            }
        }
        roots.into_iter().filter(|d| d.is_dir()).map(|d| d.to_string_lossy().into_owned()).collect()
    }

    fn start_export(&mut self, make: &Make, out: PathBuf) {
        let job = Arc::new(Job::default());
        let (cfg, main) = self.saved_mixer();
        let (cfg, main, path, j, which) = (cfg.clone(), main.to_string(), self.db_path.clone(), job.clone(), make.which());
        let songs = if make.with_songs { make.songs.clone() } else { Vec::new() };
        let to = out.clone();
        let work = std::thread::spawn(move || {
            let db = library::open(&path).map_err(|e| e.to_string())?;
            package::export(&db, &cfg, &main, &songs, &which, &to, &j)
        });
        self.pack = Some(Pack::Work(job, Work::Export(out, work)));
    }

    fn start_install(&mut self, file: PathBuf, options: Options) {
        let job = Arc::new(Job::default());
        let (cfg, main) = self.saved_mixer();
        let (cfg, main, path, j, home) = (cfg.clone(), main.to_string(), self.db_path.clone(), job.clone(), library::home(&self.db));
        let work = std::thread::spawn(move || {
            let db = library::open(&path).map_err(|e| e.to_string())?;
            package::install(&db, &cfg, &main, &file, &home, &options, &j)
        });
        self.pack = Some(Pack::Work(job, Work::Install(work)));
    }

    /// Take the result of a package job that has ended.
    pub(super) fn poll_package(&mut self, now: f64) {
        let ended = matches!(&self.pack, Some(Pack::Work(_, Work::Export(_, j))) if j.is_finished()) || matches!(&self.pack, Some(Pack::Work(_, Work::Install(j))) if j.is_finished()) || matches!(&self.pack, Some(Pack::Work(_, Work::Read(j, _))) if j.is_finished());
        if !ended {
            return;
        }
        let Some(Pack::Work(_, work)) = self.pack.take() else { return };
        let mut lines = Vec::new();
        let (failed, error) = match work {
            Work::Read(j, options) => match j.join().unwrap_or_else(|_| Err("crashed".into())) {
                Ok(c) => {
                    self.pack = Some(Pack::Open(c, options));
                    return;
                }
                Err(e) => (t("เปิดแพ็กเกจไม่ได้"), e),
            },
            Work::Export(out, j) => match j.join().unwrap_or_else(|_| Err("crashed".into())) {
                Ok(made) => {
                    lines.extend(out.metadata().map(|m| (mb(m.len()), false)));
                    if made.songs > 0 {
                        lines.push((format!("{} {}", t("ใส่เพลงแล้ว"), count(made.songs, t("เพลง"))), false));
                    }
                    let heading = if made.failed.is_empty() { t("สร้างแพ็กเกจแล้ว") } else { t("สร้างแพ็กเกจแล้ว แต่ใส่บางเพลงไม่ได้") };
                    lines.extend(made.failed.into_iter().map(|e| (e, true)));
                    self.pack = Some(Pack::Done(Report { heading, file: Some(out), lines }));
                    return;
                }
                Err(e) => (t("สร้างแพ็กเกจไม่สำเร็จ"), e),
            },
            Work::Install(j) => match j.join().unwrap_or_else(|_| Err("crashed".into())) {
                Ok(r) => {
                    let songs = t("เพลง");
                    for (n, what, unit) in [(r.songs, t("เพิ่มเพลงแล้ว"), songs), (r.had, t("มีอยู่แล้ว"), songs), (r.left, t("ยังไม่ได้ติดตั้ง"), songs), (r.profiles, t("ติดตั้งโปรไฟล์แล้ว"), t("โปรไฟล์")), (r.fonts, t("เพิ่มซาวด์ฟ้อนท์แล้ว"), t("ไฟล์"))] {
                        if n > 0 {
                            lines.push((format!("{what} {}", count(n, unit)), false));
                        }
                    }
                    if lines.is_empty() && r.notes.is_empty() && r.failed.is_empty() {
                        lines.push((t("มีทุกอย่างในแพ็กเกจนี้อยู่แล้ว").into(), false));
                    }
                    let heading = if r.left > 0 {
                        t("หยุดก่อนติดตั้งครบ")
                    } else if r.failed.is_empty() {
                        t("ติดตั้งแพ็กเกจแล้ว")
                    } else {
                        t("ติดตั้งแพ็กเกจแล้ว แต่บางเพลงไม่สำเร็จ")
                    };
                    lines.extend(r.failed.into_iter().map(|e| (e, true)));
                    lines.extend(r.notes.into_iter().map(|e| (e, false)));
                    self.merge_package(r.merge, now);
                    self.refresh_manage();
                    self.pack = Some(Pack::Done(Report { heading, file: None, lines }));
                    return;
                }
                Err(e) => (t("ติดตั้งแพ็กเกจไม่สำเร็จ"), e),
            },
        };
        if error == package::STOPPED {
            self.toast(now, t("หยุดแล้ว"));
        } else {
            self.pack = Some(Pack::Done(Report { heading: failed, file: None, lines: vec![(error, true)] }));
        }
    }

    fn merge_package(&mut self, merge: package::Merge, now: f64) {
        if merge.is_empty() {
            return;
        }
        let mut cfg = self.prefs.engine.clone();
        merge.apply(&mut cfg, &mut self.sf_path);
        library::set_setting(&self.db, "soundfont", &self.sf_path);
        if self.player.is_none() {
            self.prefs.engine = cfg;
            self.prefs.save(&self.db);
            self.restart_audio();
        } else {
            let dev = self.prefs.audio_device.clone();
            self.apply_sound(crate::fx_ui::Action::ReloadSoundFonts, cfg, dev, now);
        }
        if let Some(saved) = &mut self.settings_saved {
            *saved = (self.prefs.clone(), self.sf_path.clone(), self.vst.plugins.clone());
        }
    }

    pub(super) fn package_ui(&mut self, ctx: &egui::Context, now: f64) {
        let Some(mut pack) = self.pack.take() else { return };
        let room = ctx.content_rect().size();
        let (mut close, mut go, mut home) = (false, false, false);
        let modal = manage::add_modal("package").show(ctx, |ui| {
            ui.set_width((room.x - 80.0).min(560.0));
            // on a phone every line counts: room for the warning only when it is there
            let warned = matches!(&pack, Pack::Open(_, o) if o.profiles == Same::Replace);
            let body = (room.y - if warned { 240.0 } else { 208.0 }).clamp(80.0, 560.0);
            let scroll = || egui::ScrollArea::vertical().max_height(body).auto_shrink([false, true]);
            match &mut pack {
                Pack::Make(make) => {
                    title(ui, t("สร้างแพ็กเกจ"));
                    let mut changed = false;
                    scroll().show(ui, |ui| {
                        theme::section(ui, t("รายการเพลง"));
                        let songs = count(make.songs.len(), t("เพลง"));
                        if make.queue {
                            ui.add_enabled(!make.songs.is_empty(), egui::Checkbox::new(&mut make.with_songs, format!("{} ({songs})", t("เพลงในคิว"))));
                            theme::help(ui, t("เลือกเพลงเองได้ที่ จัดการรายการเพลง ติ๊กเพลงแล้วกด ส่งออกแพ็กเกจ"));
                        } else {
                            ui.label(format!("{} {songs}", t("ที่เลือกไว้")));
                        }
                        theme::section(ui, t("โปรไฟล์มิกเซอร์"));
                        let cfg = &self.saved_mixer().0;
                        let mut all = make.picked.iter().all(|p| *p);
                        if ui.checkbox(&mut all, RichText::new(t("เลือกทั้งหมด")).strong()).changed() {
                            make.picked.fill(all);
                            changed = true;
                        }
                        ui.indent("profiles", |ui| {
                            for (i, on) in make.picked.iter_mut().enumerate() {
                                changed |= ui.checkbox(on, crate::mixer_ui::profile_name(cfg, i)).changed();
                            }
                        });
                        if !make.fonts.is_empty() {
                            theme::section(ui, t("ซาวด์ฟ้อนท์ที่ติดไปด้วย"));
                            for (path, size) in &make.fonts {
                                ui.horizontal(|ui| {
                                    match size {
                                        Some(s) => ui.label(RichText::new(mb(*s)).color(theme::MUTED)),
                                        None => ui.label(RichText::new(t("ไม่พบไฟล์")).color(theme::DANGER)),
                                    };
                                    ui.add(egui::Label::new(theme::file_name(&path.to_string_lossy())).truncate()).on_hover_text(path.to_string_lossy());
                                });
                            }
                        }
                        if make.picked.contains(&true) {
                            theme::help(ui, t("รวมรูปของกลุ่มเครื่องดนตรีด้วย ไม่รวมบัส เอฟเฟกต์หลัก และไฟล์ปลั๊กอิน VST"));
                        }
                    });
                    if changed {
                        let (cfg, main) = self.saved_mixer();
                        make.fonts = package::fonts(cfg, main, &make.which());
                    }
                    ui.add_space(8.0);
                    let songs = if make.with_songs { make.songs.len() } else { 0 };
                    let profiles = make.which().len();
                    let (any, lost) = (songs + profiles > 0, make.fonts.iter().any(|f| f.1.is_none()));
                    if lost {
                        ui.label(RichText::new(t("หาไฟล์ซาวด์ฟ้อนท์ไม่พบ เอาโปรไฟล์ที่ใช้ไฟล์นั้นออก หรือเพิ่มไฟล์ที่หน้าซาวด์ฟ้อนท์")).color(theme::DANGER));
                    } else if any {
                        let size = if songs > 0 { make.size } else { 0 } + make.fonts.iter().filter_map(|f| f.1).sum::<u64>();
                        ui.label(summary(songs, profiles, size));
                    } else {
                        theme::help(ui, t("เลือกเพลงหรือโปรไฟล์อย่างน้อยหนึ่งรายการ"));
                    }
                    ui.horizontal(|ui| {
                        go = ui.add_enabled(any && !lost, main_button(t("บันทึกเป็นไฟล์…"))).clicked();
                        close = ui.button(t("ยกเลิก")).clicked();
                    });
                }
                Pack::Open(c, o) => {
                    title(ui, t("ติดตั้งแพ็กเกจ"));
                    ui.add(egui::Label::new(RichText::new(theme::file_name(&c.file.to_string_lossy())).color(theme::GOLD)).truncate());
                    scroll().show(ui, |ui| {
                        theme::section(ui, t("ติดตั้งลงโฟลเดอร์หลัก"));
                        ui.horizontal(|ui| {
                            home = ui.button(t("เปลี่ยน…")).clicked();
                            theme::path(ui, &c.home.to_string_lossy());
                        });
                        theme::help(ui, t("รวมกับของเดิม ไม่เขียนทับไฟล์ที่มีอยู่ ไฟล์ที่เหมือนกันไม่คัดลอกซ้ำ"));
                        let [new, had, other] = c.songs.map(|s| s.0);
                        if new + had + other > 0 {
                            theme::section(ui, t("รายการเพลง"));
                            for (n, what) in [(new, t("เพลงใหม่")), (had, t("มีอยู่แล้ว")), (other, t("รหัสซ้ำกับเพลงอื่น"))] {
                                if n > 0 {
                                    ui.label(format!("{what} {}", count(n, t("เพลง"))));
                                }
                            }
                            if other > 0 {
                                ui.indent("codes", |ui| {
                                    ui.radio_value(&mut o.new_codes, true, t("เพิ่มโดยใช้รหัสใหม่"));
                                    ui.radio_value(&mut o.new_codes, false, t("ไม่เพิ่ม"));
                                });
                            }
                        }
                        if !c.profiles.is_empty() {
                            theme::section(ui, t("โปรไฟล์มิกเซอร์"));
                            for p in &c.profiles {
                                ui.horizontal(|ui| {
                                    ui.label(&p.name);
                                    match p.here {
                                        Here::New => {}
                                        Here::Same => theme::badge(ui, t("มีแล้ว เหมือนกัน"), theme::OK),
                                        Here::Other => theme::badge(ui, t("ชื่อซ้ำ ค่าต่างกัน"), theme::GOLD),
                                    }
                                });
                            }
                            if let Some(p) = c.profiles.iter().find(|p| p.here == Here::Other) {
                                ui.add_space(4.0);
                                ui.label(t("โปรไฟล์ที่ชื่อซ้ำแต่ค่าต่างกัน"));
                                ui.indent("same", |ui| {
                                    ui.radio_value(&mut o.profiles, Same::Rename, format!("{} {} (2)", t("เพิ่มเป็นชื่อใหม่ เช่น"), p.name));
                                    ui.radio_value(&mut o.profiles, Same::Replace, t("แทนที่ของเดิม"));
                                    ui.radio_value(&mut o.profiles, Same::Skip, t("ใช้ของเดิม"));
                                });
                            }
                        }
                        if !c.fonts.is_empty() {
                            theme::section(ui, t("ซาวด์ฟ้อนท์"));
                            for (name, size, here) in &c.fonts {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(mb(*size)).color(theme::MUTED));
                                    if *here {
                                        theme::badge(ui, t("มีแล้ว เหมือนกัน"), theme::OK);
                                    }
                                    ui.add(egui::Label::new(name).truncate());
                                });
                            }
                        }
                    });
                    ui.add_space(8.0);
                    // outside what scrolls, so that it is seen
                    if o.profiles == Same::Replace && c.profiles.iter().any(|p| p.here == Here::Other) {
                        ui.label(RichText::new(t("ค่าที่ปรับไว้ในโปรไฟล์เดิมจะหายไป เรียกคืนไม่ได้")).color(theme::DANGER));
                    }
                    match c.adds(o) {
                        (0, 0, _) => ui.label(t("ไม่มีอะไรต้องเพิ่ม")),
                        (songs, profiles, bytes) => ui.label(format!("{} {}", t("จะติดตั้ง"), summary(songs, profiles, bytes))),
                    };
                    ui.horizontal(|ui| {
                        go = ui.add(main_button(t("ติดตั้ง"))).clicked();
                        close = ui.button(t("ยกเลิก")).clicked();
                    });
                }
                Pack::Work(job, work) => {
                    title(ui, match work {
                        Work::Read(..) => t("กำลังเทียบแพ็กเกจกับของที่มีอยู่"),
                        Work::Export(..) => t("กำลังสร้างแพ็กเกจ"),
                        Work::Install(..) => t("กำลังติดตั้งแพ็กเกจ"),
                    });
                    ui.add(egui::ProgressBar::new(job.progress().min(1.0)).show_percentage());
                    ui.add_space(8.0);
                    let stopping = job.stop.load(Ordering::Relaxed);
                    if ui.add_enabled(!stopping, egui::Button::new(if stopping { t("กำลังหยุด…") } else { t("หยุด") })).clicked() {
                        job.stop.store(true, Ordering::Relaxed);
                    }
                }
                Pack::Done(Report { heading, file, lines }) => {
                    title(ui, heading);
                    if let Some(f) = file {
                        theme::path(ui, &f.to_string_lossy());
                    }
                    scroll().show_rows(ui, 24.0, lines.len(), |ui, rows| {
                        for (line, bad) in &lines[rows] {
                            ui.add(egui::Label::new(RichText::new(line).color(if *bad { theme::DANGER } else { theme::TEXT })).truncate()).on_hover_text(line);
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        close = ui.button(t("ปิดหน้าต่าง")).clicked();
                        if let Some(f) = file.as_ref().filter(|_| !ANDROID)
                            && ui.button(t("เปิดโฟลเดอร์")).clicked()
                        {
                            show_file(f);
                        }
                    });
                }
            }
        });
        // a click beside it closes only what is not a question: ticks are easily lost
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        close |= !matches!(pack, Pack::Work(..)) && esc || matches!(pack, Pack::Done(..)) && modal.should_close();
        if home && let Pack::Open(c, _) = &pack {
            // the app's main folder changes only when it is installed
            if let Some(d) = rfd::FileDialog::new().set_directory(&c.home).pick_folder()
                && d != c.home
                && let Pack::Open(c, o) = pack
            {
                return self.start_read(c.file, d, o);
            }
            self.pack = Some(pack);
            return;
        }
        if go {
            match pack {
                Pack::Make(make) => {
                    let out = rfd::FileDialog::new().add_filter("Ultra Karaoke package", &[package::EXT]).set_file_name(format!("ultra-karaoke.{}", package::EXT)).save_file();
                    match out {
                        Some(mut f) => {
                            if f.extension().is_none() {
                                f.set_extension(package::EXT);
                            }
                            self.start_export(&make, f);
                        }
                        None => self.pack = Some(Pack::Make(make)),
                    }
                }
                Pack::Open(c, o) => {
                    if c.home == library::home(&self.db) || self.set_home(Some(&c.home), now) {
                        self.start_install(c.file, o);
                    } else {
                        self.pack = Some(Pack::Open(c, o));
                    }
                }
                _ => {}
            }
        } else if !close {
            self.pack = Some(pack);
        }
    }

    /// Settings › Import / export: packages.
    pub(super) fn packages_section(&mut self, ui: &mut egui::Ui, dirty: bool) {
        theme::section(ui, t("แพ็กเกจ"));
        theme::help(ui, t("รวมเพลงและโปรไฟล์มิกเซอร์ พร้อมซาวด์ฟ้อนท์ที่โปรไฟล์ใช้ เป็นไฟล์เดียว แล้วนำไปติดตั้งรวมกับของเดิมในเครื่องอื่น"));
        let ready = self.can_pack();
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new(t("สร้างแพ็กเกจ…"))).on_disabled_hover_text(t("กำลังเพิ่มเพลง รอให้เสร็จก่อน")).clicked() {
                self.ask_package(Vec::new());
            }
            let why = if dirty { t("บันทึกหรือยกเลิกการตั้งค่าที่แก้ไว้ก่อน") } else { t("กำลังเพิ่มเพลง รอให้เสร็จก่อน") };
            if ui.add_enabled(ready && !dirty, egui::Button::new(t("ติดตั้งแพ็กเกจ…"))).on_disabled_hover_text(why).clicked() {
                self.open_package();
            }
        });
    }
}
