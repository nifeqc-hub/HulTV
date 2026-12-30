//! Display geometry and optional VUI fields shared by the TS and FLV paths.
use super::{BitReader, read_ue, strip_emulation_prevention};

pub(super) type Color = (u16, u16, u16, bool);

pub(super) fn crop(br: &mut BitReader<'_>, w: u32, h: u32, chroma: u32, rows: u32) -> Option<(u32,u32)> {
    let mut width = w;
    let mut height = h;
    if br.read_bits(1)? != 0 {
        let x = if matches!(chroma, 1 | 2) { 2 } else { 1 };
        let y = rows * if chroma == 1 { 2 } else { 1 };
        let horizontal = read_ue(br)?.checked_add(read_ue(br)?)?;
        let vertical = read_ue(br)?.checked_add(read_ue(br)?)?;
        width = w.checked_sub(horizontal.checked_mul(x)?)?;
        height = h.checked_sub(vertical.checked_mul(y)?)?;
    }
    (width > 0 && height > 0 && w <= 16384 && h <= 16384).then_some((width,height))
}

pub(super) fn color(br: &mut BitReader<'_>) -> Option<Color> {
    if br.read_bits(1)? == 0 { return None; }
    if br.read_bits(1)? != 0 && br.read_bits(8)? == 255 { br.skip_bits(32)?; }
    if br.read_bits(1)? != 0 { br.skip_bits(1)?; }
    if br.read_bits(1)? == 0 { return None; }
    br.skip_bits(3)?;
    let full = br.read_bits(1)? != 0;
    if br.read_bits(1)? == 0 { return full.then_some((2,2,2,true)); }
    Some((br.read_bits(8)? as u16, br.read_bits(8)? as u16, br.read_bits(8)? as u16, full))
}

pub(super) fn avc(config: &[u8]) -> Option<(u32,u32,Option<Color>)> {
    if config.len() < 8 || config[0] != 1 || config[5] & 31 == 0 { return None; }
    let size = u16::from_be_bytes([config[6],config[7]]) as usize;
    let sps = config.get(8..8+size)?;
    if sps.first()? & 0x9f != 7 { return None; }
    let rbsp = strip_emulation_prevention(&sps[1..]);
    let br = &mut BitReader::new(&rbsp);
    let profile = br.read_bits(8)?;
    br.skip_bits(16)?;
    read_ue(br)?;
    let mut chroma = 1;
    if matches!(profile, 44|83|86|100|110|118|122|128|134|135|138|139|144|244) {
        chroma = read_ue(br)?;
        if chroma > 3 { return None; }
        let lists = if chroma == 3 { 12 } else { 8 };
        if chroma == 3 && br.read_bits(1)? != 0 { chroma = 0; }
        read_ue(br)?;
        read_ue(br)?;
        br.skip_bits(1)?;
        if br.read_bits(1)? != 0 {
            for i in 0..lists {
                if br.read_bits(1)? == 0 { continue; }
                let mut scale = 8i64;
                for _ in 0..(if i < 6 { 16 } else { 64 }) {
                    let code = i64::from(read_ue(br)?);
                    let delta = if code & 1 == 0 { -code/2 } else { (code+1)/2 };
                    scale = (scale + delta).rem_euclid(256);
                    if scale == 0 { break; }
                }
            }
        }
    }
    read_ue(br)?;
    match read_ue(br)? {
        0 => { read_ue(br)?; }
        1 => {
            br.skip_bits(1)?;
            read_ue(br)?;
            read_ue(br)?;
            let count = read_ue(br)?;
            if count > 255 { return None; }
            for _ in 0..count { read_ue(br)?; }
        }
        2 => {}
        _ => return None,
    }
    read_ue(br)?;
    br.skip_bits(1)?;
    let w = read_ue(br)?.checked_add(1)?.checked_mul(16)?;
    let map_rows = read_ue(br)?.checked_add(1)?;
    let rows = 2 - br.read_bits(1)?;
    if rows == 2 { br.skip_bits(1)?; }
    br.skip_bits(1)?;
    let (w,h) = crop(br,w,map_rows.checked_mul(16 * rows)?,chroma,rows)?;
    Some((w,h,color(br)))
}

pub(super) fn skip_hevc_scaling(br: &mut BitReader<'_>) -> Option<()> {
    for size in 0..4 {
        for _ in 0..(if size == 3 { 2 } else { 6 }) {
            if br.read_bits(1)? == 0 { read_ue(br)?; continue; }
            if size > 1 { read_ue(br)?; }
            for _ in 0..(if size == 0 { 16 } else { 64 }) { read_ue(br)?; }
        }
    }
    Some(())
}

pub(super) fn skip_hevc_rps(br: &mut BitReader<'_>) -> Option<()> {
    let count = read_ue(br)?;
    if count > 64 { return None; }
    let mut previous = 0;
    for index in 0..count {
        if index != 0 && br.read_bits(1)? != 0 {
            br.skip_bits(1)?;
            read_ue(br)?;
            let mut used = 0;
            for _ in 0..=previous {
                if br.read_bits(1)? != 0 || br.read_bits(1)? != 0 { used += 1; }
            }
            previous = used;
        } else {
            previous = read_ue(br)?.checked_add(read_ue(br)?)?;
            if previous > 64 { return None; }
            for _ in 0..previous { read_ue(br)?; br.skip_bits(1)?; }
        }
    }
    Some(())
}
