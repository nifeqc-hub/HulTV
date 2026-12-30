// Enhanced FLV carries no mandatory container dimensions. Derive them from
// the sequence header (AV1) or uncompressed key frame header (VP9).
use crate::ts::BitReader;

fn dimensions(width: u32, height: u32) -> Option<(u32, u32)> {
    (width <= 8192 && height <= 8192 && width * height <= 8192 * 4320).then_some((width, height))
}

pub(super) fn vp9(data: &[u8]) -> Option<(u32, u32)> {
    let mut bits = BitReader::new(data);
    if bits.read_bits(2)? != 2 { return None; }
    let profile = bits.read_bits(1)? | (bits.read_bits(1)? << 1);
    if profile == 3 && bits.read_bits(1)? != 0 { return None; }
    if bits.read_bits(2)? != 0 { return None; } // show_existing_frame, frame_type
    bits.skip_bits(2)?;
    if bits.read_bits(24)? != 0x498342 { return None; }
    if profile >= 2 { bits.skip_bits(1)?; }
    if bits.read_bits(3)? != 7 {
        bits.skip_bits(1)?;
        if profile & 1 != 0 { bits.skip_bits(3)?; }
    } else if profile & 1 != 0 {
        bits.skip_bits(1)?;
    } else { return None; }
    dimensions(bits.read_bits(16)? + 1, bits.read_bits(16)? + 1)
}

pub(super) fn av1(mut obus: &[u8]) -> Option<(u32, u32)> {
    while let Some((&header, rest)) = obus.split_first() {
        if header & 0x81 != 0 { return None; }
        obus = rest.get(usize::from(header & 4 != 0)..)?;
        let mut size = obus.len();
        if header & 2 != 0 {
            size = 0;
            for shift in (0..=28).step_by(7) {
                let (&v, tail) = obus.split_first()?;
                obus = tail;
                if shift == 28 && v > 15 { return None; }
                size |= usize::from(v & 127) << shift;
                if v & 128 == 0 { break; }
            }
        }
        let body = obus.get(..size)?;
        if (header >> 3) & 15 == 1 { return sequence(body); }
        obus = &obus[size..];
    }
    None
}

fn sequence(data: &[u8]) -> Option<(u32, u32)> {
    let mut bits = BitReader::new(data);
    bits.skip_bits(4)?;
    if bits.read_bits(1)? != 0 {
        bits.skip_bits(5)?;
    } else {
        let mut delay_bits = 0;
        if bits.read_bits(1)? != 0 {
            bits.skip_bits(64)?;
            if bits.read_bits(1)? != 0 {
                let mut zeros = 0;
                while bits.read_bits(1)? == 0 {
                    zeros += 1;
                    if zeros > 31 { return None; }
                }
                bits.skip_bits(zeros)?;
            }
            if bits.read_bits(1)? != 0 {
                delay_bits = bits.read_bits(5)? as usize + 1;
                bits.skip_bits(42)?;
            }
        }
        let display = bits.read_bits(1)? != 0;
        for _ in 0..=bits.read_bits(5)? {
            bits.skip_bits(12)?;
            if bits.read_bits(5)? > 7 { bits.skip_bits(1)?; }
            if delay_bits != 0 && bits.read_bits(1)? != 0 { bits.skip_bits(2 * delay_bits + 1)?; }
            if display && bits.read_bits(1)? != 0 { bits.skip_bits(4)?; }
        }
    }
    let w = bits.read_bits(4)? as usize + 1;
    let h = bits.read_bits(4)? as usize + 1;
    dimensions(bits.read_bits(w)? + 1, bits.read_bits(h)? + 1)
}

#[test]
fn truncated_sequence_headers_are_rejected() {
    assert!(vp9(&[0x82, 0x49, 0x83, 0x42]).is_none());
    assert!(av1(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0xff]).is_none());
    assert!(av1(&[0x0a, 1, 0]).is_none());
}
