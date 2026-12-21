//! Minimal dBase III reader for eXtreme Karaoke's `Data/SONG.DBF` (character fields, TIS-620).

/// Read the named fields of every live record, in the order of `want` (missing field = "").
pub fn read(raw: &[u8], want: &[&str]) -> Result<Vec<Vec<String>>, String> {
    let hdr = raw.get(..32).ok_or("DBF: truncated header")?;
    let n = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    let hl = u16::from_le_bytes(hdr[8..10].try_into().unwrap()) as usize;
    let rl = u16::from_le_bytes(hdr[10..12].try_into().unwrap()) as usize;

    // field descriptors: 32 bytes each, terminated by 0x0D; record data starts after the deletion flag
    let mut fields = Vec::new();
    let mut off = 1;
    for d in raw.get(32..hl).ok_or("DBF: bad header length")?.chunks(32) {
        if d[0] == 0x0D || d.len() < 32 {
            break;
        }
        let name = String::from_utf8_lossy(d[..11].split(|&b| b == 0).next().unwrap_or(&[])).to_string();
        let len = d[16] as usize;
        fields.push((name, off, len));
        off += len;
    }
    let cols: Vec<Option<(usize, usize)>> =
        want.iter().map(|w| fields.iter().find(|f| f.0.eq_ignore_ascii_case(w)).map(|f| (f.1, f.2))).collect();

    let mut out = Vec::with_capacity(n);
    for r in raw.get(hl..).unwrap_or(&[]).chunks_exact(rl.max(1)).take(n) {
        if r[0] == b'*' {
            continue; // deleted
        }
        out.push(
            cols.iter()
                .map(|c| c.and_then(|(o, l)| r.get(o..o + l)).map_or(String::new(), |b| crate::ncn::thai(b).trim().to_string()))
                .collect(),
        );
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    /// Build a DBF with character fields (inverse of `read`).
    pub fn build(fields: &[(&str, u8)], rows: &[&[&str]], deleted: &[usize]) -> Vec<u8> {
        let rl = 1 + fields.iter().map(|f| f.1 as usize).sum::<usize>();
        let hl = 32 + 32 * fields.len() + 1;
        let mut f = vec![0u8; 32];
        f[0] = 3;
        f[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        f[8..10].copy_from_slice(&(hl as u16).to_le_bytes());
        f[10..12].copy_from_slice(&(rl as u16).to_le_bytes());
        for (name, len) in fields {
            let mut d = [0u8; 32];
            d[..name.len()].copy_from_slice(name.as_bytes());
            d[11] = b'C';
            d[16] = *len;
            f.extend(d);
        }
        f.push(0x0D);
        for (i, row) in rows.iter().enumerate() {
            f.push(if deleted.contains(&i) { b'*' } else { b' ' });
            for ((_, len), v) in fields.iter().zip(row.iter()) {
                let mut b = encoding_rs::WINDOWS_874.encode(v).0.into_owned();
                b.resize(*len as usize, b' ');
                f.extend(b);
            }
        }
        f.push(0x1A);
        f
    }

    #[test]
    fn read_fields() {
        let raw = build(&[("CODE", 8), ("TITLE", 20)], &[&["00001", "ทำได้เพียง"], &["00002", "x"], &["00003", "ลบแล้ว"]], &[2]);
        let rows = super::read(&raw, &["TITLE", "CODE", "NOPE"]).unwrap();
        assert_eq!(rows, [["ทำได้เพียง", "00001", ""], ["x", "00002", ""]]);
        assert!(super::read(b"short", &["CODE"]).is_err());
    }
}
