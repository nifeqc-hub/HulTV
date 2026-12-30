//! Static metadata is supplementary. Only an explicit transfer function signals PQ/HLG.
use crate::VideoColorInfo;

pub(crate) fn mastering(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() != 24 { return None; }
    let coord = |i: usize| u16::from_be_bytes([data[i], data[i + 1]]) as u32;
    for i in (0..16).step_by(4) {
        if !(1..=50_000).contains(&(coord(i) + coord(i + 2))) { return None; }
    }
    let max = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let min = u32::from_be_bytes(data[20..24].try_into().ok()?);
    (min < max && max <= 100_000_000).then(|| data.to_vec())
}

pub(crate) fn light(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() != 4 { return None; }
    let peak = u16::from_be_bytes([data[0], data[1]]);
    let average = u16::from_be_bytes([data[2], data[3]]);
    ((peak != 0 || average != 0) && (peak == 0 || average <= peak)).then(|| data.to_vec())
}

#[derive(Default)]
pub(crate) struct StaticHdr {
    display: Option<Vec<u8>>,
    levels: Option<Vec<u8>>,
    scanned: usize,
}

fn field(input: &mut &[u8]) -> Option<usize> {
    let mut total = 0;
    loop {
        let (&byte, rest) = input.split_first()?;
        *input = rest;
        total += byte as usize;
        if byte != 255 { return Some(total); }
    }
}

impl StaticHdr {
    pub fn sei(&mut self, payload: &[u8]) {
        if self.scanned >= 16_384 || (self.display.is_some() && self.levels.is_some()) { return; }
        let length = payload.len().min(16_384 - self.scanned);
        self.scanned += length;
        let rbsp = crate::ts::strip_emulation_prevention(&payload[..length]);
        let mut input = rbsp.as_slice();
        while input.len() >= 2 {
            let Some(kind) = field(&mut input) else { break; };
            let Some(size) = field(&mut input) else { break; };
            let Some(body) = input.get(..size) else { break; };
            match kind {
                137 if self.display.is_none() => self.display = mastering(body),
                144 if self.levels.is_none() => self.levels = light(body),
                _ => {}
            }
            input = &input[size..];
        }
    }

    pub fn apply(self, color: &mut VideoColorInfo, previous: Option<&VideoColorInfo>) {
        if color.transfer != 16 { return; }
        let prior = previous.filter(|p| p.transfer == color.transfer);
        color.mastering_display = self.display.or_else(|| prior?.mastering_display.clone());
        color.content_light_level = self.levels.or_else(|| prior?.content_light_level.clone());
    }
}
