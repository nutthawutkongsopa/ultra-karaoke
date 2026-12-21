# Ultra Karaoke

โปรแกรมคาราโอเกะ MIDI เขียนด้วย Rust รันได้ทั้ง Linux และ Windows ได้แรงบันดาลใจจาก [HandyKaraoke](https://github.com/pie62/HandyKaraoke) แต่เขียนใหม่ทั้งหมด ไม่มีโค้ดของ HandyKaraoke อยู่ในนี้

## รองรับ

| ชนิด | ไฟล์ |
|---|---|
| **EMK** (eXtreme Karaoke) | `*.emk` เฉพาะ `TYPE=MIDI` |
| **NCN** | `<root>/Song/**/X.mid` คู่กับ `<root>/Lyrics/**/X.lyr` และ `<root>/Cursor/**/X.cur` |
| **KAR** | `*.kar` / `*.mid` ที่มีเนื้อร้องฝังอยู่ใน text/lyric event |

- เสียงสังเคราะห์จาก SoundFont (`.sf2`) ผ่าน [rustysynth](https://github.com/sinshu/rustysynth)
- เนื้อร้องภาษาไทย shape ด้วย [cosmic-text](https://github.com/pop-os/cosmic-text) สระและวรรณยุกต์จึงวางตำแหน่งถูก
- ค้นหาได้จากรหัส ชื่อเพลง หรือศิลปิน มีคิวเพลง ปรับคีย์ ±12 (ตั้งแยกรายเพลงได้), tempo 50–150%, ปิดเสียงร้องนำ และคลิกแถบเวลาเพื่อเลื่อนตำแหน่ง

## หน้าจอและปุ่มลัด

หน้าจอเป็นเวทีเต็มจอแบบเดียวกับโปรแกรมคาราโอเกะตู้ ไม่มีปุ่มกด ใช้คีย์บอร์ดคุมทั้งหมด ผังปุ่มตามแบบ eXtreme Karaoke / HandyKaraoke

| ปุ่ม | ทำอะไร |
|---|---|
| พิมพ์อะไรก็ได้ | เปิดช่องค้นหา (รหัส / ชื่อเพลง / ศิลปิน) |
| ←/→ | เปิดรายชื่อเพลงทั้งหมด (ตอนค้นหาอยู่ = ดูผลลัพธ์ก่อนหน้า/ถัดไป) |
| Tab ตอนค้นหา | เปลี่ยนโหมดค้นหา: ทั้งหมด → รหัส → ชื่อเพลง → ศิลปิน |
| Enter ตอนค้นหา | เพิ่มเข้าคิว (เล่นทันทีถ้ายังไม่มีเพลงเล่นอยู่) |
| ↑/↓ | เปิดคิวเพลง แล้วเลือกเพลง |
| Enter / Del / PgUp / PgDn ในคิว | เล่นทันที / ลบ / เลื่อนขึ้น / เลื่อนลง |
| Insert / Delete | ขึ้นคีย์ / ลงคีย์ (ถ้าเปิดช่องค้นหาหรือคิวอยู่ จะตั้งคีย์ให้เพลงที่เลือก) |
| Ctrl+↑/↓ | ระดับเสียง (ถ้าเปิดช่องค้นหาหรือคิวอยู่ จะเปลี่ยนคีย์แทน) |
| Ctrl+←/→ | เทมโป ±5% |
| `*` | เปิด/ปิดเสียงร้องนำ (EMK ใช้ `VOCAL_CHANNEL` ไฟล์อื่นใช้ช่อง 9) |
| Space | แสดงรายละเอียดเพลง |
| F5/Home · F6 · F7/End | เล่น · พัก · หยุด |
| F8 · F9 | เพลงก่อนหน้า · เพลงถัดไป |
| F11 · F12 · Esc | เต็มจอ · ตั้งค่า · ปิดหน้าต่างที่เปิดอยู่ |

ช่องค้นหาและคิวเพลงจะซ่อนเองหลังไม่มีการกดปุ่ม 5 วินาที ระหว่าง intro จะแสดงชื่อเพลงตัวใหญ่ และขึ้นจุดนับถอยหลังก่อนถึงท่อนร้อง

## โครงสร้างโฟลเดอร์ (แบบ eXtreme Karaoke)

ใช้โครงสร้างเดียวกับ eXtreme ชี้ไปที่โฟลเดอร์หลักของ eXtreme ได้เลย หรือคัดลอกเพลงมาใส่ในโฟลเดอร์ของแอป ซึ่งแอปจะสร้างโครงสร้างนี้ไว้ให้ตอนเปิดครั้งแรก (`%APPDATA%\ultra-karaoke` หรือ `~/.local/share/ultra-karaoke`)

```
<Root>/Data/SONG.DBF                                   รายชื่อเพลง (ถ้ามี จะอ่านจากไฟล์นี้แทนการสแกนทีละไฟล์)
<Root>/Songs/MIDI/NCN/{Song,Lyrics,Cursor}/<ตัวแรกของรหัส>/<รหัส>.mid|lyr|cur
<Root>/Songs/MIDI/EMK/<ตัวแรกของรหัส>/<รหัส>.emk
<Root>/SoundFont/*.sf2                                 ถ้ายังไม่ได้ตั้ง SoundFont จะใช้ไฟล์แรกในนี้
```

- จับคู่ชื่อไฟล์แบบไม่สนตัวพิมพ์ใหญ่-เล็ก (ชุดเพลงจาก Windows มีทั้ง `.MID` และ `.mid` ปนกัน)
- ชุดเพลง eXtreme 2027 (217,758 เพลง) index เสร็จในประมาณ 1 วินาที
- โฟลเดอร์ที่ไม่มี `Data/SONG.DBF` จะสแกนหา EMK, NCN และ KAR ทีละไฟล์

## ใช้งาน

```sh
cargo run --release                      # เปิดโปรแกรม แล้วกด F12 เพื่อใส่โฟลเดอร์เพลง + SoundFont แล้วกด "สแกนเพลง"
cargo run --release -- song.emk a.kar    # เปิดเล่นไฟล์ทันที
```

- คลังเพลงและการตั้งค่าเก็บที่ `%APPDATA%\ultra-karaoke\library.db` (Windows) หรือ `~/.local/share/ultra-karaoke/library.db` (Linux)

## Build

- **Windows**: `cargo build --release` (ใช้ toolchain MSVC) หรือโหลด artifact จาก GitHub Actions
- **Linux**: ต้องมี `libasound2-dev` และฟอนต์ภาษาไทย (เช่น `fonts-thai-tlwg` หรือ `fonts-noto-core`)

## รูปแบบไฟล์ EMK

อ้างอิงสเปกที่ reverse-engineer ไว้ใน [RustyKaraoke/karalib `emk-spec.md`](https://github.com/RustyKaraoke/karalib) (MIT) โดยเขียนตัวถอดใหม่ใน `src/emk.rs` ไม่ได้ใช้โค้ดจาก repo นั้น

1. ทั้งไฟล์ XOR ด้วย key 8 ไบต์ ถอดแล้วขึ้นต้นด้วย `.SFDS`
2. ค่า u64 ที่ offset `0x22` / `0x2A` บอกขอบเขตของ header list
3. แต่ละ entry ขึ้นต้นด้วย `SFDS` ตามด้วย tag และช่วง offset ของข้อมูล
4. ข้อมูลแต่ละส่วนเป็น zlib: `SONG_INFO`, `MIDI_DATA`, `LYRIC_DATA` (TIS-620) และ `CURSOR_DATA` (u16 ต่อตัวอักษร หน่วยเป็น 1/24 beat)

ใช้กับไฟล์ที่คุณมีสิทธิ์ใช้งานเท่านั้น

## Test

```sh
cargo test
```

test ทั้งหมดสร้างไฟล์ EMK/NCN/KAR ขึ้นเองตอนรัน ถ้ามีโฟลเดอร์ `testdata/` (ถูก gitignore ไว้) จะทดสอบกับไฟล์ในนั้นเพิ่มด้วย

## ยังไม่ทำ

VST/FX, medley, mixer ราย channel, EMK ที่ไม่ใช่ MIDI (MP3/วิดีโอ) และการเลือกอุปกรณ์เสียงออก

## License

MIT
