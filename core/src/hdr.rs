//! Honor private EHDR framing. Recognising a resource does not interpret its
//! rendering parameters; conversion profiles live in `engine::hdr::honor`.
use crate::binary::le;
use crate::{fail, fail_as, ErrorKind, Result};

pub struct HonorEhdr<'a> {
    pub extension: &'a [u8],
    pub header: &'a [u8],
    /// Empty in the metadata-only variant; otherwise a complete JPEG.
    pub luma: &'a [u8],
}

/// Validate Honor's obfuscated-marker single-channel luma JPEG (`mode_flags`
/// bit 24 / `0x01000000`), where the 5 framing markers are masked to avoid
/// confusing naive JPEG scanners:
/// `SOI 0xD8->0x67`, `APP0 0xE0->0x79`, `DQT 0xDB->0x82`, `SOF0 0xC0->0x65`,
/// `EOI 0xD9->0x76` (`DHT 0xC4` and `SOS 0xDA` stay unchanged).
fn validate_obfuscated_luma_jpeg(luma: &[u8]) -> bool {
    if luma.len() < 16 || luma[0..2] != [0xFF, 0x67] || luma[luma.len() - 2..] != [0xFF, 0x76] {
        return false;
    }
    let mut pos = 2usize;
    let n = luma.len();
    let mut has_dqt = false;
    let mut has_sof = false;
    while pos < n {
        if luma[pos] != 0xFF {
            return false;
        }
        while pos < n && luma[pos] == 0xFF {
            pos += 1;
        }
        if pos >= n {
            return false;
        }
        let marker = luma[pos];
        pos += 1;
        if marker == 0x76 || marker == 0x67 || marker == 0xD8 || marker == 0xD9 {
            return false;
        }
        if pos + 2 > n {
            return false;
        }
        let seg_len = u16::from_be_bytes([luma[pos], luma[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > n {
            return false;
        }
        let payload = &luma[pos + 2..pos + seg_len];
        match marker {
            0x82 | 0xDB => has_dqt = true,
            0x65 | 0xC0 => {
                // 8-bit 1-channel grayscale SOF0: precision(1) + h(2) + w(2) + Nf(1) + comp(3)
                if payload.len() != 9 || payload[0] != 8 || payload[5] != 1 {
                    return false;
                }
                let h = u16::from_be_bytes([payload[1], payload[2]]);
                let w = u16::from_be_bytes([payload[3], payload[4]]);
                if h == 0 || w == 0 {
                    return false;
                }
                has_sof = true;
            }
            0xDA => {
                if !has_dqt || !has_sof {
                    return false;
                }
                let mut scan = pos + seg_len;
                while let Some(rel) = memchr::memchr(0xFF, &luma[scan..]) {
                    let ff = scan + rel;
                    if ff + 1 >= n {
                        return false;
                    }
                    let nxt = luma[ff + 1];
                    if nxt == 0x00 || (0xD0..=0xD7).contains(&nxt) {
                        scan = ff + 2;
                    } else if nxt == 0xFF {
                        scan = ff + 1;
                    } else if nxt == 0x76 {
                        return ff + 2 == n;
                    } else {
                        return false;
                    }
                }
                return false;
            }
            _ => {}
        }
        pos += seg_len;
    }
    false
}

pub fn honor_ehdr(data: &[u8], image_end: usize) -> Result<Option<HonorEhdr<'_>>> {
    let ext_footer = b"HiHonor_ExtInfo\0\0\0\0\0";
    let ehdr_footer = b"HiHonor_EhdrEn\0\0\0\0\0\0";
    let has_ext = data.ends_with(ext_footer);
    let has_direct_ehdr = !has_ext && data.ends_with(ehdr_footer);
    if !has_ext && !has_direct_ehdr {
        return Ok(None);
    }
    if image_end > data.len() {
        return fail("荣耀私有 HDR 静态扩展范围无效，未丢弃原数据");
    }
    // Honor's editor can leave an empty metadata record after a
    // complete standard gain map. This is not a private luminance resource.
    // Recognise only the observed empty record, retain it byte for byte, and
    // leave all other payloads subject to the existing strict parser.
    if has_ext && &data[image_end..] == b"{}\x02\0\0\0HiHonor_ExtInfo\0\0\0\0\0" {
        return Ok(Some(HonorEhdr {
            extension: &data[image_end..],
            header: &[],
            luma: &[],
        }));
    }
    let tail = &data[image_end..];
    let count = tail.len();
    // A full-resolution luma JPEG can exceed 1 MiB even at 12 MP. Bound
    // parsing separately from the conversion profile's pixel/format checks.
    let min_len = if has_ext { 193 } else { 172 };
    if !(min_len..=16 * 1024 * 1024).contains(&count) {
        return fail("荣耀私有 HDR 静态扩展范围无效，未丢弃原数据");
    }

    let ehdr_end = if has_ext {
        let json_len = le(tail, count - 24, 4)?;
        if !(1..=4096).contains(&json_len) {
            return fail_as(
                ErrorKind::Unsupported,
                "荣耀私有 HDR 扩展版本尚不支持，未丢弃原数据",
            );
        }
        let Some(json_start) = count.checked_sub(24 + json_len) else {
            return fail("荣耀私有 HDR 扩展长度无效，未丢弃原数据");
        };
        if crate::honor_ehdr::parse::validate_extinfo_json(&tail[json_start..count - 24]).is_none()
        {
            return fail_as(
                ErrorKind::Unsupported,
                "荣耀私有 HDR 扩展版本尚不支持，未丢弃原数据",
            );
        }
        json_start
    } else {
        count
    };

    if ehdr_end < 28 + 128 + 12 + 4 {
        return fail("荣耀私有 HDR 扩展长度无效，未丢弃原数据");
    }
    let name = ehdr_end - 20;
    let size_at = name - 4;
    if tail[name..ehdr_end] != *ehdr_footer || le(tail, size_at - 4, 4)? != 128 {
        return fail_as(
            ErrorKind::Unsupported,
            "荣耀私有 HDR 扩展版本尚不支持，未丢弃原数据",
        );
    }
    let size = le(tail, size_at, 4)?;
    let Some(payload) = size_at.checked_sub(size).filter(|_| size >= 132) else {
        return fail("荣耀私有 HDR 扩展长度无效，未丢弃原数据");
    };
    let Some(prefix) = payload.checked_sub(12).filter(|p| *p >= 4) else {
        return fail("荣耀私有 HDR 扩展长度无效，未丢弃原数据");
    };
    if &tail[payload - 8..payload] != b"CDRDATA\0"
        || le(tail, prefix, 4)? != prefix
        || le(tail, 0, 4)? > prefix
    {
        return fail("荣耀私有 HDR 扩展长度无效，未丢弃原数据");
    }
    let header_at = size_at - 132;
    let header = &tail[header_at..header_at + 128];
    let luma = &tail[payload..header_at];
    if !luma.is_empty() {
        let mode_flags = le(header, 4, 4)?;
        let obfuscated = (mode_flags & 0x0100_0000) != 0 && luma.starts_with(&[0xFF, 0x67]);
        let luma_ok = if obfuscated {
            validate_obfuscated_luma_jpeg(luma)
        } else {
            crate::jpeg::segments(luma)
                .ok()
                .and_then(|segs| segs.last().map(|s| s.end))
                == Some(luma.len())
        };
        if !luma_ok {
            return fail("荣耀私有 HDR 亮度 JPEG 范围无效，未丢弃原数据");
        }
    }
    Ok(Some(HonorEhdr {
        extension: tail,
        header,
        luma,
    }))
}

pub fn honor_private(data: &[u8], image_end: usize) -> Result<Option<&[u8]>> {
    Ok(honor_ehdr(data, image_end)?.map(|h| h.extension))
}

/// Recognise a declared standard gain-map version without interpreting or
/// manufacturing HDR parameters. Unknown/conflicting versions remain opaque.
pub fn known_ultra_version(data: &[u8]) -> Result<bool> {
    let maps = crate::jpeg::auxiliary(data)?;
    if maps.len() != 2 {
        return Ok(false);
    }
    let mut versions = Vec::new();
    for image in std::iter::once(data).chain(maps.iter().skip(1).map(|r| &data[r.clone()])) {
        for packet in crate::xmp::packets(image)? {
            versions.extend(
                packet
                    .values(crate::xmp::HDR, "Version")
                    .into_iter()
                    .map(|v| v.to_string()),
            );
        }
    }
    Ok(!versions.is_empty() && versions.iter().all(|v| v.trim() == "1.0"))
}
