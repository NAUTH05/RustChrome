//! Strict subset of Chromium's CRX3 format. Only the signed developer identity
//! is established here. A self-signed package is not a store endorsement.
use super::{safe_path, MAX_EXTENSION_BYTES, MAX_EXTENSION_FILES};
use ring::{digest, signature};
use spki::{der::Decode, SubjectPublicKeyInfoRef};
use std::io::{Cursor, Read};
use std::path::Path;

const BAD: &str = "Malformed or unsupported CRX3 header";
const INVALID: &str = "Invalid CRX3 signature or signing identity";

// All fields in the supported CRX3 envelope are length-delimited. Reject
// unknown wire types, duplicate singletons and non-canonical lengths.
fn integer(input: &mut &[u8]) -> Result<usize, String> {
    let mut n = 0;
    for i in 0..4 {
        let (&b, rest) = input.split_first().ok_or(BAD)?;
        *input = rest;
        n |= ((b & 127) as usize) << (7 * i);
        if b < 128 {
            return if i > 0 && b == 0 {
                Err(BAD.into())
            } else {
                Ok(n)
            };
        }
    }
    Err(BAD.into())
}
fn fields(mut data: &[u8]) -> Result<Vec<(usize, &[u8])>, String> {
    let mut result = Vec::new();
    while !data.is_empty() {
        let tag = integer(&mut data)?;
        let size = integer(&mut data)?;
        if tag & 7 != 2 || result.len() >= 10 || size > data.len() {
            return Err(BAD.into());
        }
        let (value, rest) = data.split_at(size);
        result.push((tag >> 3, value));
        data = rest;
    }
    Ok(result)
}
fn one<'a>(values: &[(usize, &'a [u8])], key: usize) -> Result<&'a [u8], String> {
    let mut found = values.iter().filter(|(tag, _)| *tag == key);
    let val = found.next().ok_or(BAD)?.1;
    if found.next().is_some() || val.is_empty() {
        return Err(BAD.into());
    }
    Ok(val)
}

pub(super) fn verify(raw: &[u8]) -> Result<(&[u8], String, String), String> {
    if raw.len() < 12 || raw.len() > MAX_EXTENSION_BYTES as usize || &raw[..8] != b"Cr24\x03\0\0\0"
    {
        return Err(BAD.into());
    }
    let length = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
    if length > 1024 * 1024 || 12 + length >= raw.len() {
        return Err(BAD.into());
    }
    let (header, zip) = raw[12..].split_at(length);
    let header = fields(header)?;
    let signed = one(&header, 10000)?;
    let signed_fields = fields(signed)?;
    let id = one(&signed_fields, 1)?;
    if signed_fields.len() != 1 || id.len() != 16 || !zip.starts_with(b"PK\x03\x04") {
        return Err(BAD.into());
    }
    let payload = [
        b"CRX3 SignedData\0".as_slice(),
        &(signed.len() as u32).to_le_bytes(),
        signed,
        zip,
    ]
    .concat();
    let mut developer = None;
    for (kind, proof) in header {
        if kind == 10000 {
            continue;
        }
        let proof = fields(proof)?;
        if proof.len() != 2 {
            return Err(BAD.into());
        }
        let der = one(&proof, 1)?;
        let sig = one(&proof, 2)?;
        let key = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| INVALID)?;
        let alg: &dyn signature::VerificationAlgorithm =
            match (kind, key.algorithm.oid.to_string().as_str()) {
                (2, "1.2.840.113549.1.1.1")
                    if key.algorithm.parameters.is_none_or(|p| p.is_null()) =>
                {
                    &signature::RSA_PKCS1_2048_8192_SHA256
                }
                (3, "1.2.840.10045.2.1")
                    if key
                        .algorithm
                        .parameters_oid()
                        .is_ok_and(|p| p.to_string() == "1.2.840.10045.3.1.7") =>
                {
                    &signature::ECDSA_P256_SHA256_ASN1
                }
                _ => return Err(INVALID.into()),
            };
        signature::UnparsedPublicKey::new(alg, key.subject_public_key.as_bytes().ok_or(INVALID)?)
            .verify(&payload, sig)
            .map_err(|_| INVALID)?;
        if &digest::digest(&digest::SHA256, der).as_ref()[..16] == id
            && developer.replace(der).is_some()
        {
            return Err(INVALID.into());
        }
    }
    let key = crate::pages::base64_encode(developer.ok_or(INVALID)?);
    let identity = id
        .iter()
        .flat_map(|b| [b >> 4, b & 15])
        .map(|v| (b'a' + v) as char)
        .collect();
    Ok((zip, identity, key))
}

// Check the classic central directory before handing untrusted size/count
// hints to the ZIP reader. ZIP64, multi-disk archives and comments are excluded.
pub(super) fn extract(zip: &[u8], root: &Path) -> Result<(), String> {
    const BAD_ZIP: &str = "Invalid or oversized extension ZIP";
    let end = zip
        .get(zip.len().checked_sub(22).ok_or(BAD_ZIP)?..)
        .ok_or(BAD_ZIP)?;
    if &end[..8] != b"PK\x05\x06\0\0\0\0" || end[20..] != [0, 0] || end[8..10] != end[10..12] {
        return Err(BAD_ZIP.into());
    }
    let count = u16::from_le_bytes(end[10..12].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(end[12..16].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(end[16..20].try_into().unwrap()) as usize;
    if count == 0
        || count > MAX_EXTENSION_FILES
        || size > 1024 * 1024
        || offset.checked_add(size) != Some(zip.len() - 22)
    {
        return Err(BAD_ZIP.into());
    }
    // Reject DOS reparse attributes even when a ZIP reader masks them from unix_mode().
    let mut directory = &zip[offset..offset + size];
    for _ in 0..count {
        if directory.len() < 46 || &directory[..4] != b"PK\x01\x02" || directory[39] & 4 != 0 {
            return Err(BAD_ZIP.into());
        }
        let length = [28, 30, 32].iter().fold(46usize, |n, &i| {
            n + u16::from_le_bytes([directory[i], directory[i + 1]]) as usize
        });
        directory = directory.get(length..).ok_or(BAD_ZIP)?;
    }
    if !directory.is_empty() {
        return Err(BAD_ZIP.into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(|_| BAD_ZIP)?;
    if archive.len() != count || archive.has_overlapping_files().map_err(|_| BAD_ZIP)? {
        return Err(BAD_ZIP.into());
    }
    let mut remaining = MAX_EXTENSION_BYTES;
    for index in 0..count {
        let mut file = archive.by_index(index).map_err(|_| BAD_ZIP)?;
        let mode = file.unix_mode().unwrap_or(0) & 0o170000;
        if file.encrypted()
            || file.is_symlink()
            || !matches!(mode, 0 | 0o100000 | 0o040000)
            || file.size() > remaining
        {
            return Err(BAD_ZIP.into());
        }
        let name = std::str::from_utf8(file.name_raw()).map_err(|_| BAD_ZIP)?;
        let target = root.join(safe_path(name.strip_suffix('/').unwrap_or(name))?);
        if file.is_dir() {
            if file.size() != 0 {
                return Err(BAD_ZIP.into());
            }
            std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
            continue;
        }
        std::fs::create_dir_all(target.parent().ok_or(BAD_ZIP)?).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create_new(target)
            .map_err(|e| format!("Duplicate or invalid extension file: {e}"))?;
        let size = file.size();
        let written =
            std::io::copy(&mut file.by_ref().take(size + 1), &mut out).map_err(|_| BAD_ZIP)?;
        if written != size {
            return Err(BAD_ZIP.into());
        }
        remaining -= written;
    }
    Ok(())
}
