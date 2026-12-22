use flate2::read::DeflateDecoder;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Component, Path, PathBuf};

#[inline]
fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Zip-Slip-safe path join: rejects absolute paths, Windows prefixes, and `..` traversal.
fn safe_join(root: &Path, entry_name: &str) -> Option<PathBuf> {
    let normalized = entry_name.replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') {
        return None;
    }
    let mut out = root.to_path_buf();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Fast Zip-Slip-safe mmap archive extractor in Rust.
/// Uses direct zero-copy writes for STORED entries and streaming `flate2` for DEFLATE entries.
/// Returns `"OK;FILES=N;SKIPPED=M"` on success.
pub fn extract_zip_to_dir(src: &[u8], dst_dir: &str) -> Result<String, String> {
    let root = Path::new(dst_dir);
    fs::create_dir_all(root).map_err(|e| e.to_string())?;

    let (cd_off, cd_end) = crate::dex::find_zip_cd_range_pub(src)?;
    let mut p = cd_off;
    let mut extracted = 0usize;
    let mut skipped = 0usize;

    while p + 46 <= cd_end && src[p..p + 4] == [0x50, 0x4B, 0x01, 0x02] {
        let gp_flags = u16_le(src, p + 8).unwrap_or(0);
        let method = u16_le(src, p + 10).unwrap_or(0);
        let comp_size = u32_le(src, p + 20).unwrap_or(0) as usize;
        let name_len = u16_le(src, p + 28).unwrap_or(0) as usize;
        let extra_len = u16_le(src, p + 30).unwrap_or(0) as usize;
        let comment_len = u16_le(src, p + 32).unwrap_or(0) as usize;
        let lfh_off = u32_le(src, p + 42).unwrap_or(0) as usize;

        let cd_entry_end = p + 46 + name_len + extra_len + comment_len;
        if cd_entry_end > cd_end {
            break;
        }
        let raw_name = &src[p + 46..p + 46 + name_len];
        let name = String::from_utf8_lossy(raw_name);
        p = cd_entry_end;

        // Skip encrypted entries or unsupported compression methods instead of aborting the whole APK.
        if (gp_flags & 0x01) != 0 || (method != 0 && method != 8) {
            skipped += 1;
            continue;
        }

        let Some(target) = safe_join(root, &name) else {
            skipped += 1;
            continue;
        };

        if name.ends_with('/') || name.ends_with('\\') {
            let _ = fs::create_dir_all(&target);
            continue;
        }

        if lfh_off + 30 > src.len() || src[lfh_off..lfh_off + 4] != [0x50, 0x4B, 0x03, 0x04] {
            skipped += 1;
            continue;
        }
        let lfh_name_len = u16_le(src, lfh_off + 26).unwrap_or(0) as usize;
        let lfh_extra_len = u16_le(src, lfh_off + 28).unwrap_or(0) as usize;
        let payload_start = lfh_off + 30 + lfh_name_len + lfh_extra_len;
        let Some(payload_end) = payload_start.checked_add(comp_size) else {
            skipped += 1;
            continue;
        };
        if payload_end > src.len() {
            skipped += 1;
            continue;
        }
        let payload = &src[payload_start..payload_end];

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let out_file = File::create(&target).map_err(|e| e.to_string())?;
        let mut w = BufWriter::with_capacity(256 * 1024, out_file);
        let ok = if method == 0 {
            w.write_all(payload).is_ok()
        } else {
            let mut dec = DeflateDecoder::new(payload);
            std::io::copy(&mut dec, &mut w).is_ok()
        };
        if !ok {
            drop(w);
            let _ = fs::remove_file(&target);
            skipped += 1;
            continue;
        }
        let _ = w.flush();
        extracted += 1;
    }

    Ok(format!("OK;FILES={extracted};SKIPPED={skipped}"))
}

/// Instant pure-Rust ZIP Central Directory listing (zero decompression, <10ms on huge APKs).
/// Returns newline-separated `entry_name\tuncomp_size`.
pub fn list_zip_entries(src: &[u8]) -> Result<String, String> {
    let (cd_off, cd_end) = crate::dex::find_zip_cd_range_pub(src)?;
    let mut p = cd_off;
    let mut out = String::with_capacity(64 * 1024);
    while p + 46 <= cd_end && src[p..p + 4] == [0x50, 0x4B, 0x01, 0x02] {
        let uncomp_size = u32_le(src, p + 24).unwrap_or(0);
        let name_len = u16_le(src, p + 28).unwrap_or(0) as usize;
        let extra_len = u16_le(src, p + 30).unwrap_or(0) as usize;
        let comment_len = u16_le(src, p + 32).unwrap_or(0) as usize;
        let cd_entry_end = p + 46 + name_len + extra_len + comment_len;
        if cd_entry_end > cd_end {
            break;
        }
        let name = String::from_utf8_lossy(&src[p + 46..p + 46 + name_len]).replace('\\', "/");
        p = cd_entry_end;
        if !name.is_empty() && !name.ends_with('/') {
            use std::fmt::Write as _;
            let _ = writeln!(out, "{name}\t{uncomp_size}");
        }
    }
    Ok(out)
}

/// Extracts a single named entry from an APK/ZIP into `out_file` in <5ms.
pub fn extract_zip_entry(src: &[u8], target_name: &str, out_file: &str) -> Result<String, String> {
    let (cd_off, cd_end) = crate::dex::find_zip_cd_range_pub(src)?;
    let mut p = cd_off;
    let norm_target = target_name.replace('\\', "/");
    while p + 46 <= cd_end && src[p..p + 4] == [0x50, 0x4B, 0x01, 0x02] {
        let gp_flags = u16_le(src, p + 8).unwrap_or(0);
        let method = u16_le(src, p + 10).unwrap_or(0);
        let comp_size = u32_le(src, p + 20).unwrap_or(0) as usize;
        let name_len = u16_le(src, p + 28).unwrap_or(0) as usize;
        let extra_len = u16_le(src, p + 30).unwrap_or(0) as usize;
        let comment_len = u16_le(src, p + 32).unwrap_or(0) as usize;
        let lfh_off = u32_le(src, p + 42).unwrap_or(0) as usize;
        let cd_entry_end = p + 46 + name_len + extra_len + comment_len;
        if cd_entry_end > cd_end {
            break;
        }
        let name = String::from_utf8_lossy(&src[p + 46..p + 46 + name_len]).replace('\\', "/");
        p = cd_entry_end;
        if name != norm_target {
            continue;
        }
        if (gp_flags & 0x01) != 0 || (method != 0 && method != 8) {
            return Err("Entry encrypted or unsupported compression".to_string());
        }
        if lfh_off + 30 > src.len() || src[lfh_off..lfh_off + 4] != [0x50, 0x4B, 0x03, 0x04] {
            return Err("Corrupt LFH".to_string());
        }
        let lfh_name_len = u16_le(src, lfh_off + 26).unwrap_or(0) as usize;
        let lfh_extra_len = u16_le(src, lfh_off + 28).unwrap_or(0) as usize;
        let payload_start = lfh_off + 30 + lfh_name_len + lfh_extra_len;
        let payload_end = payload_start.checked_add(comp_size).ok_or("Payload overflow")?;
        if payload_end > src.len() {
            return Err("Payload out of bounds".to_string());
        }
        let out_path = Path::new(out_file);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut w = BufWriter::with_capacity(256 * 1024, File::create(out_path).map_err(|e| e.to_string())?);
        if method == 0 {
            w.write_all(&src[payload_start..payload_end]).map_err(|e| e.to_string())?;
        } else {
            let mut dec = DeflateDecoder::new(&src[payload_start..payload_end]);
            std::io::copy(&mut dec, &mut w).map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
        return Ok("OK".to_string());
    }
    Err(format!("Entry not found: {target_name}"))
}

/// Pure-Rust streaming APK/ZIP entry replacer (updates or appends `entry_name` from `new_file`).
/// Preserves existing compression/payloads for untouched entries, strips stale `META-INF/*`
/// signatures, and writes atomically via a `.tmp` file.
pub fn replace_zip_entry(zip_path: &str, entry_name: &str, new_file: &str) -> Result<String, String> {
    let zip_f = File::open(zip_path).map_err(|e| format!("Open ZIP failed: {e}"))?;
    let meta = zip_f.metadata().map_err(|e| e.to_string())?;
    if meta.len() < 22 || meta.len() > crate::MAX_ENGINE_MMAP_BYTES {
        return Err("ZIP size out of mmap range".to_string());
    }
    let mmap = unsafe { memmap2::Mmap::map(&zip_f) }.map_err(|e| e.to_string())?;
    let src = &mmap[..];
    let (cd_off, cd_end) = crate::dex::find_zip_cd_range_pub(src)?;
    let new_data = fs::read(new_file).map_err(|e| format!("Read replacement failed: {e}"))?;
    let norm_target = entry_name.replace('\\', "/");

    let tmp_path = format!("{zip_path}.tmp");
    let out_f = File::create(&tmp_path).map_err(|e| e.to_string())?;
    let mut w = BufWriter::with_capacity(512 * 1024, out_f);

    struct CdRec {
        hdr: [u8; 46],
        name: Vec<u8>,
        extra: Vec<u8>,
        comment: Vec<u8>,
        local_off: u32,
    }
    let mut new_cd: Vec<CdRec> = Vec::with_capacity(256);
    let mut out_pos: usize = 0;
    let mut p = cd_off;
    let mut replaced = false;

    while p + 46 <= cd_end && src[p..p + 4] == [0x50, 0x4B, 0x01, 0x02] {
        let comp_size = u32_le(src, p + 20).unwrap_or(0) as usize;
        let name_len = u16_le(src, p + 28).unwrap_or(0) as usize;
        let extra_len = u16_le(src, p + 30).unwrap_or(0) as usize;
        let comment_len = u16_le(src, p + 32).unwrap_or(0) as usize;
        let lfh_off = u32_le(src, p + 42).unwrap_or(0) as usize;
        let cd_entry_end = p + 46 + name_len + extra_len + comment_len;
        if cd_entry_end > cd_end {
            break;
        }
        let name = String::from_utf8_lossy(&src[p + 46..p + 46 + name_len]).replace('\\', "/");
        let cd_hdr = &src[p..p + 46];
        let cd_extra = &src[p + 46 + name_len..p + 46 + name_len + extra_len];
        let cd_comment = &src[p + 46 + name_len + extra_len..cd_entry_end];
        p = cd_entry_end;

        let upper = name.to_ascii_uppercase();
        if upper.starts_with("META-INF/")
            && (upper == "META-INF/MANIFEST.MF"
                || upper.ends_with(".SF")
                || upper.ends_with(".RSA")
                || upper.ends_with(".DSA")
                || upper.ends_with(".EC"))
        {
            continue;
        }

        if name == norm_target {
            let (loc, crc, sz) = write_stored_zip_entry(&mut w, &mut out_pos, &norm_target, &new_data)?;
            let mut hdr = [0u8; 46];
            hdr[0..4].copy_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
            hdr[6..8].copy_from_slice(&20u16.to_le_bytes());
            hdr[16..20].copy_from_slice(&crc.to_le_bytes());
            hdr[20..24].copy_from_slice(&sz.to_le_bytes());
            hdr[24..28].copy_from_slice(&sz.to_le_bytes());
            hdr[28..30].copy_from_slice(&(norm_target.len() as u16).to_le_bytes());
            hdr[42..46].copy_from_slice(&loc.to_le_bytes());
            new_cd.push(CdRec {
                hdr,
                name: norm_target.as_bytes().to_vec(),
                extra: Vec::new(),
                comment: Vec::new(),
                local_off: loc,
            });
            replaced = true;
            continue;
        }

        if lfh_off + 30 > src.len() || src[lfh_off..lfh_off + 4] != [0x50, 0x4B, 0x03, 0x04] {
            continue;
        }
        let lfh_n = u16_le(src, lfh_off + 26).unwrap_or(0) as usize;
        let lfh_e = u16_le(src, lfh_off + 28).unwrap_or(0) as usize;
        let ps = lfh_off + 30 + lfh_n + lfh_e;
        let Some(pe) = ps.checked_add(comp_size) else { continue };
        if pe > src.len() {
            continue;
        }
        let loc = out_pos as u32;
        w.write_all(&src[lfh_off..pe]).map_err(|e| e.to_string())?;
        out_pos += pe - lfh_off;

        let mut hdr = [0u8; 46];
        hdr.copy_from_slice(cd_hdr);
        hdr[42..46].copy_from_slice(&loc.to_le_bytes());
        new_cd.push(CdRec {
            hdr,
            name: name.into_bytes(),
            extra: cd_extra.to_vec(),
            comment: cd_comment.to_vec(),
            local_off: loc,
        });
    }

    if !replaced {
        let (loc, crc, sz) = write_stored_zip_entry(&mut w, &mut out_pos, &norm_target, &new_data)?;
        let mut hdr = [0u8; 46];
        hdr[0..4].copy_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
        hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
        hdr[6..8].copy_from_slice(&20u16.to_le_bytes());
        hdr[16..20].copy_from_slice(&crc.to_le_bytes());
        hdr[20..24].copy_from_slice(&sz.to_le_bytes());
        hdr[24..28].copy_from_slice(&sz.to_le_bytes());
        hdr[28..30].copy_from_slice(&(norm_target.len() as u16).to_le_bytes());
        hdr[42..46].copy_from_slice(&loc.to_le_bytes());
        new_cd.push(CdRec {
            hdr,
            name: norm_target.as_bytes().to_vec(),
            extra: Vec::new(),
            comment: Vec::new(),
            local_off: loc,
        });
    }

    let cd_start = out_pos as u32;
    let total = new_cd.len();
    for rec in &new_cd {
        let mut hdr = rec.hdr;
        hdr[28..30].copy_from_slice(&(rec.name.len() as u16).to_le_bytes());
        hdr[30..32].copy_from_slice(&(rec.extra.len() as u16).to_le_bytes());
        hdr[32..34].copy_from_slice(&(rec.comment.len() as u16).to_le_bytes());
        hdr[42..46].copy_from_slice(&rec.local_off.to_le_bytes());
        w.write_all(&hdr).map_err(|e| e.to_string())?;
        w.write_all(&rec.name).map_err(|e| e.to_string())?;
        w.write_all(&rec.extra).map_err(|e| e.to_string())?;
        w.write_all(&rec.comment).map_err(|e| e.to_string())?;
        out_pos += 46 + rec.name.len() + rec.extra.len() + rec.comment.len();
    }
    let cd_sz = (out_pos as u32).saturating_sub(cd_start);
    let cnt16 = total.min(u16::MAX as usize) as u16;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    eocd[8..10].copy_from_slice(&cnt16.to_le_bytes());
    eocd[10..12].copy_from_slice(&cnt16.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_sz.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_start.to_le_bytes());
    w.write_all(&eocd).map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())?;
    drop(w);
    drop(mmap);
    drop(zip_f);
    fs::rename(&tmp_path, zip_path).map_err(|e| e.to_string())?;
    Ok(format!("OK;SAVED={norm_target};SIZE={}", new_data.len()))
}

fn write_stored_zip_entry<W: Write>(w: &mut W, out_pos: &mut usize, name: &str, data: &[u8]) -> Result<(u32, u32, u32), String> {
    let nb = name.as_bytes();
    let crc = crc32fast::hash(data);
    let sz = data.len() as u32;
    let loc = *out_pos as u32;
    let mut lfh = [0u8; 30];
    lfh[0..4].copy_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
    lfh[4..6].copy_from_slice(&20u16.to_le_bytes());
    lfh[14..18].copy_from_slice(&crc.to_le_bytes());
    lfh[18..22].copy_from_slice(&sz.to_le_bytes());
    lfh[22..26].copy_from_slice(&sz.to_le_bytes());
    lfh[26..28].copy_from_slice(&(nb.len() as u16).to_le_bytes());
    w.write_all(&lfh).map_err(|e| e.to_string())?;
    w.write_all(nb).map_err(|e| e.to_string())?;
    w.write_all(data).map_err(|e| e.to_string())?;
    *out_pos += 30 + nb.len() + data.len();
    Ok((loc, crc, sz))
}

/// Fast iterative, symlink-safe recursive directory byte counter in Rust.
/// Eliminates JVM `File.listFiles()` object churn on huge folders.
/// Returns `Ok(total_bytes)` or `Err` if root cannot be read.
pub fn dir_size_bytes(root_path: &str) -> Result<u64, String> {
    let root = Path::new(root_path);
    if !root.is_dir() {
        return Err("Not a directory".to_string());
    }
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut total: u64 = 0;

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            if dir == root {
                return Err("Directory unreadable".to_string());
            }
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    Ok(total)
}
