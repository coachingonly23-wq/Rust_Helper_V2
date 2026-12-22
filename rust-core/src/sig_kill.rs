// Pure-Rust APK Signature Kill (PMS Hook) injector using rv-tools.
// Extracts the original signing certificate DER (V2 or V1 PKCS#7), patches AndroidManifest.xml
// with rm.orig_sig + SigKillProvider, appends classes{N}.dex, strips stale META-INF/*,
// and writes a clean APK ready for 1-Click Auto-Sign V1+V2+V3.

use memmap2::Mmap;
use rv_tools::apk::archive::ZipArchive;
use rv_tools::axml::{decoder as axml_dec, encoder as axml_enc};
use rv_tools::signer::{v1, v2};
use std::fs::{self, File};
use std::io::{BufWriter, Write};

const V2_SCHEME_BLOCK_ID: u32 = 0x7109_871a;

fn extract_orig_cert_der(apk_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if let Ok(Some(sb)) = v2::find_signing_block(apk_bytes) {
        if let Some((_, val)) = sb.pairs.iter().find(|(id, _)| *id == V2_SCHEME_BLOCK_ID) {
            if let Ok(signers) = v2::parse_v2_signers(val) {
                if let Some(first) = signers.first() {
                    if !first.cert_der.is_empty() {
                        return Ok(first.cert_der.clone());
                    }
                }
            }
        }
    }

    let zip = ZipArchive::parse(apk_bytes).map_err(|e| format!("ZIP parse failed: {e}"))?;
    for entry in zip.entries() {
        let up = entry.name.to_ascii_uppercase();
        if up.starts_with("META-INF/")
            && (up.ends_with(".RSA") || up.ends_with(".DSA") || up.ends_with(".EC"))
        {
            if let Ok(raw) = zip.entry_data(entry) {
                if let Ok(p7) = v1::parse_pkcs7(&raw) {
                    if !p7.cert_der.is_empty() {
                        return Ok(p7.cert_der);
                    }
                }
            }
        }
    }

    Err("No V1 or V2 signing certificate found in APK".to_string())
}

fn extract_pkg_name(xml_text: &str) -> Option<String> {
    let idx = xml_text.find("package=\"")?;
    let rest = &xml_text[idx + 9..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

pub fn kill_apk_signature_rust(
    src_apk: &str,
    cert_apk: &str,
    hook_dex_path: &str,
    dst_apk: &str,
    enhanced_orig: bool,
) -> Result<String, String> {
    let file = File::open(src_apk).map_err(|e| format!("Open APK failed: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if meta.len() < 22 || meta.len() > crate::MAX_ENGINE_MMAP_BYTES {
        return Err("APK size out of mmap range".to_string());
    }
    let mmap = unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())?;
    let src = &mmap[..];

    let cert_source_mmap;
    let cert_bytes_slice: &[u8] = if !cert_apk.is_empty() && cert_apk != src_apk {
        let cf = File::open(cert_apk).map_err(|e| format!("Open cert APK failed: {e}"))?;
        let cm = cf.metadata().map_err(|e| e.to_string())?;
        if cm.len() < 22 || cm.len() > crate::MAX_ENGINE_MMAP_BYTES {
            return Err("Cert APK size out of mmap range".to_string());
        }
        cert_source_mmap = unsafe { Mmap::map(&cf) }.map_err(|e| e.to_string())?;
        &cert_source_mmap[..]
    } else {
        src
    };

    let cert_der = extract_orig_cert_der(cert_bytes_slice)?;
    let cert_b64 = v1::b64_encode(&cert_der);
    let hook_dex = fs::read(hook_dex_path).map_err(|e| format!("Read sigkill.dex failed: {e}"))?;

    let zip = ZipArchive::parse(src).map_err(|e| format!("ZIP parse failed: {e}"))?;

    // Find next classes{N}.dex slot
    let mut max_dex = 1usize;
    let mut raw_manifest: Option<Vec<u8>> = None;
    for e in zip.entries() {
        if e.name == "AndroidManifest.xml" {
            raw_manifest = Some(zip.entry_data(e).map_err(|er| format!("Manifest read failed: {er}"))?);
        } else if e.name == "classes.dex" {
            max_dex = max_dex.max(1);
        } else if let Some(rest) = e.name.strip_prefix("classes").and_then(|s| s.strip_suffix(".dex")) {
            if let Ok(n) = rest.parse::<usize>() {
                max_dex = max_dex.max(n);
            }
        }
    }
    let next_dex_name = format!("classes{}.dex", max_dex + 1);

    let raw_xml = raw_manifest.ok_or("AndroidManifest.xml not found")?;
    let doc = axml_dec::decode(&raw_xml).map_err(|e| format!("AXML decode failed: {e}"))?;
    let xml_text = doc.to_text();
    let pkg = extract_pkg_name(&xml_text).unwrap_or_else(|| "com.app".to_string());

    if xml_text.contains("com.rustmanager.sigkill.SigKillProvider") {
        return Err("APK already patched with Signature Kill".to_string());
    }
    let close_app = "</application>";
    let insert_pos = xml_text
        .rfind(close_app)
        .ok_or("Malformed AndroidManifest.xml (missing </application>)")?;

    let inject = format!(
        "\n    <meta-data android:name=\"rm.orig_sig\" android:value=\"{cert_b64}\" />\n\
         <meta-data android:name=\"rm.orig_apk_redirect\" android:value=\"{enhanced_orig}\" />\n\
         <provider android:name=\"com.rustmanager.sigkill.SigKillProvider\" \
         android:authorities=\"{pkg}.rm.sigkill\" android:exported=\"false\" \
         android:multiprocess=\"true\" android:initOrder=\"999999\" />\n"
    );
    let mut patched_xml = String::with_capacity(xml_text.len() + inject.len());
    patched_xml.push_str(&xml_text[..insert_pos]);
    patched_xml.push_str(&inject);
    patched_xml.push_str(&xml_text[insert_pos..]);

    let new_manifest = axml_enc::encode_xml_text(&patched_xml)
        .map_err(|e| format!("AXML encode failed: {e}"))?;

    // Build output APK in pure Rust
    let out_f = File::create(dst_apk).map_err(|e| e.to_string())?;
    let mut w = BufWriter::with_capacity(512 * 1024, out_f);

    struct Rec {
        name: Vec<u8>,
        crc: u32,
        sz: u32,
        loc: u32,
    }
    let mut cd: Vec<Rec> = Vec::with_capacity(zip.entries().len() + 4);
    let mut pos: usize = 0;

    fn write_entry<W: Write>(
        w: &mut W,
        pos: &mut usize,
        name: &str,
        data: &[u8],
        cd: &mut Vec<Rec>,
    ) -> Result<(), String> {
        let nb = name.as_bytes();
        let crc = crc32fast::hash(data);
        let sz = data.len() as u32;
        let loc = *pos as u32;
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
        *pos += 30 + nb.len() + data.len();
        cd.push(Rec {
            name: nb.to_vec(),
            crc,
            sz,
            loc,
        });
        Ok(())
    }

    for e in zip.entries() {
        let up = e.name.to_ascii_uppercase();
        if e.name.ends_with('/')
            || (up.starts_with("META-INF/")
                && (up == "META-INF/MANIFEST.MF"
                    || up.ends_with(".SF")
                    || up.ends_with(".RSA")
                    || up.ends_with(".DSA")
                    || up.ends_with(".EC")))
        {
            continue;
        }
        if e.name == "AndroidManifest.xml" {
            write_entry(&mut w, &mut pos, "AndroidManifest.xml", &new_manifest, &mut cd)?;
            continue;
        }
        let data = zip.entry_data(e).map_err(|er| format!("Entry read failed ({}): {er}", e.name))?;
        write_entry(&mut w, &mut pos, &e.name, &data, &mut cd)?;
    }

    write_entry(&mut w, &mut pos, &next_dex_name, &hook_dex, &mut cd)?;
    if enhanced_orig {
        write_entry(&mut w, &mut pos, "assets/rm_orig.apk", cert_bytes_slice, &mut cd)?;
    }

    let cd_start = pos as u32;
    let total = cd.len();
    for r in &cd {
        let mut hdr = [0u8; 46];
        hdr[0..4].copy_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
        hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
        hdr[6..8].copy_from_slice(&20u16.to_le_bytes());
        hdr[16..20].copy_from_slice(&r.crc.to_le_bytes());
        hdr[20..24].copy_from_slice(&r.sz.to_le_bytes());
        hdr[24..28].copy_from_slice(&r.sz.to_le_bytes());
        hdr[28..30].copy_from_slice(&(r.name.len() as u16).to_le_bytes());
        hdr[42..46].copy_from_slice(&r.loc.to_le_bytes());
        w.write_all(&hdr).map_err(|e| e.to_string())?;
        w.write_all(&r.name).map_err(|e| e.to_string())?;
        pos += 46 + r.name.len();
    }
    let cd_sz = (pos as u32).saturating_sub(cd_start);
    let cnt16 = total.min(u16::MAX as usize) as u16;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    eocd[8..10].copy_from_slice(&cnt16.to_le_bytes());
    eocd[10..12].copy_from_slice(&cnt16.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_sz.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_start.to_le_bytes());
    w.write_all(&eocd).map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())?;

    Ok(format!(
        "OK;SIGKILL=TRUE;DEX={next_dex_name};ENHANCED={enhanced_orig};CERT_BYTES={}",
        cert_der.len()
    ))
}
