//! UI language: Thai source strings, English on request (HandyKaraoke offers ไทย / English).

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

/// Translate a Thai UI string; unknown strings pass through unchanged.
pub fn t(th: &'static str) -> &'static str {
    if !ENGLISH.load(Ordering::Relaxed) {
        return th;
    }
    EN.iter().find(|(k, _)| *k == th).map_or(th, |(_, en)| en)
}

const EN: &[(&str, &str)] = &[
    ("←/→ เลือก   Tab โหมดค้นหา   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Esc ปิด",
     "←/→ browse   Tab search mode   Ins/Del key   Enter add to queue   Esc close"),
    ("←/→ ห้องเริ่ม   Ctrl+←/→ ห้องจบ   Enter บันทึก   Esc ยกเลิก", "←/→ start bar   Ctrl+←/→ end bar   Enter save   Esc cancel"),
    ("BPM ของเมดเลย์", "Medley BPM"),
    ("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  Ctrl+↑↓ คีย์  Ctrl+S/O บันทึก/เปิด",
     "Enter play now  Del remove  PgUp/PgDn move  Ctrl+↑↓ key  Ctrl+S/O save/open"),
    ("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  Space ตัดช่วงเมดเลย์  Ctrl+S/O บันทึก/เปิด",
     "Enter play now  Del remove  PgUp/PgDn move  Space medley cut  Ctrl+S/O save/open"),
    ("การเล่น", "Playback"),
    ("กำลังสแกน...", "Scanning..."),
    ("ขนาดตัวอักษร", "Text size"),
    ("ขอบ", "outline"),
    ("ค้นหา", "Search"),
    ("คลังเพลง", "Library"),
    ("ค่าเริ่มต้น", "Defaults"),
    ("ค่าเริ่มต้นของระบบ", "System default"),
    ("คิวเพลง", "Queue"),
    ("คีย์", "Key"),
    ("คีย์เพลง", "Key"),
    ("ใช้", "Apply"),
    ("ซ่อนช่องค้นหา/คิวหลัง (วินาที)", "Hide search/queue after (s)"),
    ("ดูรายชื่อเพลง", "browse songs"),
    ("ตรวจ", "checked"),
    ("ตั้งค่า", "settings"),
    ("ตั้งค่า (F12)", "Settings (F12)"),
    ("ตัดช่วงเมดเลย์", "Medley cut"),
    ("เต็มจอ", "fullscreen"),
    ("เทมโป", "Tempo"),
    ("เนื้อร้อง", "Lyrics"),
    ("บันทึกรายการเล่นล้มเหลว", "Could not save playlist"),
    ("บันทึกรายการเล่นแล้ว", "Playlist saved"),
    ("ปิด", "off"),
    ("เปลี่ยนภาพทุก (วินาที)", "Change picture every (s)"),
    ("เปิด", "on"),
    ("เปิดไม่ได้", "Cannot open"),
    ("เปิดรายการเล่นล้มเหลว", "Could not open playlist"),
    ("พัก", "paused"),
    ("พิมพ์รหัสเพลง ชื่อเพลง หรือชื่อศิลปินได้เลย", "Type a song code, title or artist"),
    ("เพลง", "songs"),
    ("เพลงในคลัง", "songs in library"),
    ("เพิ่มเข้าคิว", "Queued"),
    ("เพิ่มโฟลเดอร์…", "Add folder…"),
    ("ฟอนต์", "Font"),
    ("โฟลเดอร์ (สไลด์)…", "Folder (slideshow)…"),
    ("โฟลเดอร์หลักแบบ eXtreme (มี Data/SONG.DBF) อ่านรายชื่อจาก SONG.DBF ส่วนโฟลเดอร์อื่นจะสแกนหา EMK, NCN และ KAR ทีละไฟล์",
     "eXtreme-style roots (with Data/SONG.DBF) are indexed from SONG.DBF; other folders are scanned file by file for EMK, NCN and KAR"),
    ("ไฟล์", "files"),
    ("ภาพพื้นหลัง", "Background"),
    ("ภาษา", "Language"),
    ("เมดเลย์", "Medley"),
    ("ไม่พบเพลง", "No match"),
    ("ไม่มี", "none"),
    ("ไม่มีไฟล์ไหนเป็นเพลงที่สมบูรณ์", "no complete songs found"),
    ("ยังไม่ได้เลือก SoundFont (.sf2) กด F12 เพื่อตั้งค่า", "No SoundFont (.sf2) selected, press F12"),
    ("ยังไม่มีเพลงในคิว", "Queue is empty"),
    ("ยังไม่ร้อง", "Unsung"),
    ("รหัส", "Code"),
    ("ร้องแล้ว", "Sung"),
    ("ระดับเสียง", "Volume"),
    ("รายการ", "entries"),
    ("รูป…", "Picture…"),
    ("ล้าง", "Clear"),
    ("เล่นเพลงถัดไปในคิวอัตโนมัติ", "Play the next queued song automatically"),
    ("เลือก…", "Browse…"),
    ("สแกนเพลง", "Scan songs"),
    ("สแกนไม่สำเร็จ", "Scan failed"),
    ("สแกนเสร็จ: ได้", "Scan done:"),
    ("เสียง", "Sound"),
    ("เสียงร้อง", "Vocal"),
    ("เสียงร้องนำ: ปิด", "Guide vocal: off"),
    ("เสียงร้องนำ: เปิด", "Guide vocal: on"),
    ("หน้าจอ", "Display"),
    ("ห้อง", "Bar"),
    ("อยู่บนสุดตลอดเวลา", "Always on top"),
    ("ทั้งหมด", "All"),
    ("ตามเพลง", "From song"),
    ("กลอง", "Drums"),
    ("คืนค่าตามเพลง", "Back to the song's settings"),
    ("มิกเซอร์ช่องสัญญาณ (F2)", "Channel mixer (F2)"),
    ("มิกเซอร์กลุ่มเครื่องดนตรี (F2)", "Instrument mixer (F2)"),
    ("รีเซ็ต", "Reset"),
    ("มิกเซอร์", "Mixer"),
    ("ล็อกเสียงเบส", "Lock bass patch"),
    ("ล็อกชุดกลอง", "Lock drum kit"),
    ("ล็อกเสียงทำนอง", "Lock melody patch"),
    ("แสดง VU meter บนจอ", "Show VU meter on screen"),
    ("ค้างค่าสูงสุด (วินาที)", "Peak hold (s)"),
    ("เปิดมิกเซอร์ (F2)", "Open mixer (F2)"),
    ("+ เพิ่มเอฟเฟกต์", "+ Add effect"),
    ("สเตอริโอ", "Stereo"),
    ("โมโน", "Mono"),
    ("ลำโพงซ้าย", "Left speaker"),
    ("ลำโพงขวา", "Right speaker"),
    ("เอฟเฟกต์และการต่อเสียง (F3)", "Effects & routing (F3)"),
    ("เสียงรวม (Master)", "Master"),
    ("บัสกรุ๊ป", "Bus groups"),
    ("แต่ละบัสมีเอฟเฟกต์และลำโพงของตัวเอง ช่องที่ไม่ได้เลือกในบัสไหนจะเล่นผ่านบัสหลัก", "Each bus has its own effects and speaker; channels no bus claims play through the main bus"),
    ("ระดับ", "Level"),
    ("ลบบัส", "Remove bus"),
    ("ช่อง", "Ch"),
    ("บัสหลัก: ทุกช่องที่บัสอื่นไม่ได้เลือก", "Main bus: every channel no other bus claims"),
    ("+ เพิ่มบัส", "+ Add bus"),
    ("ซาวด์ฟ้อนท์", "SoundFonts"),
    ("+ เพิ่มซาวด์ฟ้อนท์…", "+ Add SoundFont…"),
    ("ตารางเลือกใช้ซาวด์ฟ้อนท์ตามเครื่องดนตรี", "SoundFont per instrument"),
    ("กลอง (ช่อง 10)", "Drums (ch 10)"),
    ("ทั้งกลุ่ม", "Whole family"),
    ("อุปกรณ์เสียงและ MIDI out", "Audio device & MIDI out"),
    ("อุปกรณ์เสียงออก", "Output device"),
    ("ค้นหาอุปกรณ์ใหม่", "Rescan devices"),
    ("ส่งช่องสัญญาณออกไปเครื่องดนตรีภายนอก (MIDI out)", "Send channels to external instruments (MIDI out)"),
    ("ไม่พบพอร์ต MIDI out", "No MIDI out ports found"),
    ("ซินธ์ภายใน", "Internal synth"),
    ("คลิกขวา = เมนู", "right-click = menu"),
    ("ตั้งค่า…", "Settings…"),
    ("มิกเซอร์…", "Mixer…"),
    ("เอฟเฟกต์และการต่อเสียง…", "Effects & routing…"),
    ("เปิดรายการเล่น…", "Open playlist…"),
    ("บันทึกรายการเล่น…", "Save playlist…"),
    ("ระบบ 2 หน้าจอ", "Second screen"),
    ("เต็มหน้าจอ (ย่อ/ขยาย)", "Fullscreen (toggle)"),
    ("ตรวจสอบอัปเดต…", "Check for updates…"),
    ("กำลังตรวจสอบอัปเดต…", "Checking for updates…"),
    ("เกี่ยวกับ…", "About…"),
    ("ออกจากโปรแกรม", "Quit"),
    ("ลบเพลงออกจากคลัง?", "Remove this song from the library?"),
    ("ลบไฟล์เพลงออกจากที่เก็บด้วย", "Also delete its files from disk"),
    ("ลบ", "Remove"),
    ("ยกเลิก", "Cancel"),
    ("ลบแล้ว", "Removed"),
    ("ลบไม่สำเร็จ", "Could not remove"),
    ("ท่านต้องการออกจากโปรแกรม?", "Quit Ultra Karaoke?"),
    ("ออก", "Quit"),
    ("โปรแกรมคาราโอเกะ MIDI (EMK, NCN, KAR) สำหรับ Linux และ Windows", "MIDI karaoke player (EMK, NCN, KAR) for Linux and Windows"),
    ("เป็นรุ่นล่าสุดแล้ว", "You have the latest version"),
    ("ตรวจสอบอัปเดตไม่ได้", "Update check failed"),
    ("มีรุ่นใหม่", "New version"),
    ("รุ่นที่ใช้อยู่", "Installed:"),
    ("เปิดหน้าดาวน์โหลด", "Open download page"),
    ("ภายหลัง", "Later"),
    ("ระบบ 2 หน้าจอ (ลากหน้าต่างที่สองไปจอที่ต้องการ แล้วดับเบิลคลิกเพื่อเต็มจอ)", "Second screen (drag the second window to a monitor, double-click for fullscreen)"),
    ("รหัสเพลง", "Code"),
    ("ชื่อเพลง", "Title"),
    ("ศิลปิน", "Artist"),
    ("ปุ่มลัด: พิมพ์เพื่อค้นหา · ←→ รายชื่อเพลง · ↑↓ คิวเพลง · Ins/Del คีย์ · Ctrl+↑↓ ระดับเสียง · Ctrl+←→ เทมโป · \
      * เสียงร้องนำ · Space รายละเอียดเพลง · F2 มิกเซอร์ · F3 เอฟเฟกต์ · F4 เมดเลย์ · F5 เล่น · F6 พัก · F7 หยุด · F8 เพลงก่อน · F9 เพลงถัดไป · \
      F11 เต็มจอ · Ctrl+M K J H L U I O P กลอง",
     "Shortcuts: type to search · ←→ browse · ↑↓ queue · Ins/Del key · Ctrl+↑↓ volume · Ctrl+←→ tempo · \
      * guide vocal · Space song info · F2 mixer · F3 effects · F4 medley · F5 play · F6 pause · F7 stop · F8 previous · F9 next · \
      F11 fullscreen · Ctrl+M K J H L U I O P drums"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_table_covers_app_strings() {
        set_english(true);
        assert_eq!(t("คิวเพลง"), "Queue");
        assert_eq!(t("ไม่รู้จัก"), "ไม่รู้จัก");
        // every t("…") literal in app.rs has an English entry
        let src = [include_str!("app.rs"), include_str!("mixer_ui.rs"), include_str!("fx_ui.rs")].concat();
        let mut missing = Vec::new();
        for part in src.split("t(\"").skip(1) {
            let lit = &part[..part.find("\")").unwrap_or(0)];
            if lit.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)) && !lit.contains('\\') && !EN.iter().any(|(k, _)| *k == lit) {
                missing.push(lit.to_string());
            }
        }
        set_english(false);
        assert!(missing.is_empty(), "untranslated: {missing:?}");
    }
}
