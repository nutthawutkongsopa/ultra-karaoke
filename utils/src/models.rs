//! Model files: downloaded on first use from pinned revisions, checked by SHA-256.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;

pub struct File {
    pub name: &'static str,
    url: &'static str,
    sha256: &'static str,
    pub size: u64,
}

pub const MDX: File = File {
    name: "mdx-inst-hq4.onnx",
    url: "https://huggingface.co/aaatmy/uvr-mdx-net-onnx/resolve/1d1cf7c799e578a6ba1167c6ecbb010fe4c92649/UVR-MDX-NET-Inst_HQ_4.onnx",
    sha256: "3c4b5b9b05090fdf238f38ba5046813982d50e2a652e9cb3324ea79720c3c9c8",
    size: 59074342,
};
/// UVR MDX-Net Karaoke 2: takes the lead vocal out and leaves the backing vocals.
pub const KARA: File = File {
    name: "mdx-kara2.onnx",
    url: "https://huggingface.co/seanghay/uvr_models/resolve/6f4fc0cfb0717c9033ffed12471a53008f145b20/UVR_MDXNET_KARA_2.onnx",
    sha256: "bf32e15105a09c0f7dddd2b67346146334d6f3ecb399ed7638eba2ab07cbf5f4",
    size: 52786726,
};
pub const MELBAND: File = File {
    name: "melband-vocals.onnx",
    url: "https://huggingface.co/nyatori/mel-band-roformer-vocals-onnx/resolve/a4bf2639781cafb8b9f91bbda55c3ec625131695/melband_roformer_vocals_fp16_fused.onnx",
    sha256: "04f378a96be92607dc918ce21f5bb94096edb9737ac744a50c250fb3aa09eba6",
    size: 494813618,
};
pub const OMNI: File = File {
    name: "omni-ctc.onnx",
    url: "https://huggingface.co/OpenVoiceOS-Model-Exports/omnilingual-asr-ctc-300m-onnx/resolve/98c94f141593f68cbd5f180d267ca9b8e92f2a3f/model.int8.onnx",
    sha256: "38a6cc569d46eb382f27d85b3208b883e834ff281b2057a606ec79e4ae501545",
    size: 328094283,
};
pub const OMNI_TOKENS: File = File {
    name: "omni-tokens.txt",
    url: "https://huggingface.co/OpenVoiceOS-Model-Exports/omnilingual-asr-ctc-300m-onnx/resolve/98c94f141593f68cbd5f180d267ca9b8e92f2a3f/tokens.txt",
    sha256: "7d99997ef207ff14c2cfe825f2aa037528ea250113cc3c6392bfe49326884ba6",
    size: 90630,
};
pub const DEEPCUT: File = File {
    name: "deepcut.onnx",
    url: "https://raw.githubusercontent.com/PyThaiNLP/LEKCut/e64a9cf557d6b34697a2a898b8299f1f4897dc57/lekcut/model/deepcut.onnx",
    sha256: "ac8e4d7e28512230d8164740d195c84eca834c1c52fa0f3a69febe3a1473acc8",
    size: 2176911,
};

/// Progress of a long job: a short label and, when known, 0..1.
pub type Progress<'a> = &'a dyn Fn(&str, f32);

pub fn dir() -> PathBuf {
    crate::data_dir().join("models")
}

/// Size as shown to the user.
pub fn mb(f: &File) -> u64 {
    (f.size + 500_000) / 1_000_000
}

/// Already downloaded?
pub fn ready(f: &File) -> bool {
    dir().join(f.name).metadata().is_ok_and(|m| m.len() == f.size)
}

/// Path of a model, downloading it first if needed.
pub fn ensure(f: &File, progress: Progress) -> Result<PathBuf, String> {
    let path = dir().join(f.name);
    if ready(f) {
        return Ok(path);
    }
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let part = path.with_extension("part");
    let mut res = ureq::get(f.url).call().map_err(|e| format!("โหลดโมเดล {} ไม่สำเร็จ: {e}", f.name))?;
    let mut body = res.body_mut().as_reader();
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let (mut hash, mut buf, mut done) = (Sha256::new(), vec![0u8; 1 << 20], 0u64);
    loop {
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(&format!("กำลังโหลดโมเดล {} ({} MB)", f.name, mb(f)), done as f32 / f.size as f32);
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != f.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("โมเดล {} ไม่ครบหรือถูกแก้ไข (SHA-256 ไม่ตรง)", f.name));
    }
    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn environment() -> Result<&'static ort::environment::Environment, String> {
    static ENV: std::sync::OnceLock<Result<ort::environment::Environment, String>> = std::sync::OnceLock::new();
    ENV.get_or_init(|| ort::init().build().map_err(|e| e.to_string())).as_ref().map_err(Clone::clone)
}

/// An ONNX Runtime session over a downloaded model.
pub fn session(f: &File, progress: Progress) -> Result<ort::session::Session, String> {
    let path = ensure(f, progress)?;
    progress(&format!("กำลังเปิดโมเดล {}", f.name), 0.0);
    let env = environment()?;
    // no memory-pattern pre-allocation: it multiplies the peak RAM of the large separator
    ort::session::Session::builder(env)
        .map_err(|e| e.to_string())?
        .with_memory_pattern(false)
        .map_err(|e| e.to_string())?
        .commit_from_file(path)
        .map_err(|e| format!("{}: {e}", f.name))
}
