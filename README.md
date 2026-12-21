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
- ค้นหาได้จากรหัส ชื่อเพลง หรือศิลปิน มีคิวเพลง ปรับคีย์ ±12, tempo 50–150% และเลื่อนตำแหน่งเพลงได้

## ใช้งาน

```sh
cargo run --release                      # เปิดโปรแกรม แล้วไปที่ ⚙ ตั้งค่า เพื่อใส่โฟลเดอร์เพลง + SoundFont แล้วกด "สแกนเพลง"
cargo run --release -- song.emk a.kar    # เปิดเล่นไฟล์ทันที
```

- ค้นหา: พิมพ์ในช่องค้นหา ใช้ ↑/↓ เลือก แล้วกด Enter เพื่อเพิ่มเข้าคิว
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
