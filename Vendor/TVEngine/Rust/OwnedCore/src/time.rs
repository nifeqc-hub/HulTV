use crate::{boundary, CoreError, Id128, ScopeKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RationalTime { pub ticks: i64, pub scale: u32, pub epoch: i64 }
#[derive(Debug, Clone, uniffi::Record)]
pub struct CoreProgrammeTime { pub axis: Id128, pub revision: u64, pub time: RationalTime }
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScheduleValues {
    pub key: ScopeKey, pub axis: Id128, pub revision: u64,
    pub anchor_programme: RationalTime, pub anchor_host_ns: u64,
    pub target_delay_ns: u64, pub rate_num: u32, pub rate_den: u32,
}
fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 { let r = a % b; a = b; b = r; } a
}
pub(crate) fn from_ratio(n: i128, d: u128, epoch: i64) -> Result<RationalTime, CoreError> {
    if d == 0 { return Err(CoreError::InvalidTime); }
    let g = gcd(n.unsigned_abs(), d);
    let ticks = i64::try_from(n / i128::try_from(g).map_err(|_| CoreError::Overflow)?)
        .map_err(|_| CoreError::Overflow)?;
    let scale = u32::try_from(d / g).map_err(|_| CoreError::Overflow)?;
    Ok(RationalTime { ticks, scale, epoch })
}
fn valid(t: RationalTime) -> Result<(), CoreError> {
    if t.scale == 0 { Err(CoreError::InvalidTime) } else { Ok(()) }
}
#[uniffi::export]
pub fn normalize_time(value: RationalTime) -> Result<RationalTime, CoreError> {
    boundary(|| { valid(value)?; from_ratio(value.ticks.into(), value.scale.into(), value.epoch) })
}
#[uniffi::export]
pub fn compare_time(a: RationalTime, b: RationalTime) -> Result<i8, CoreError> {
    boundary(|| {
        valid(a)?; valid(b)?;
        if a.epoch != b.epoch { return Err(CoreError::InvalidTime); }
        Ok(match (i128::from(a.ticks) * i128::from(b.scale))
            .cmp(&(i128::from(b.ticks) * i128::from(a.scale))) {
            std::cmp::Ordering::Less => -1, std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })
    })
}
#[uniffi::export]
pub fn map_programme(raw: RationalTime, offset: RationalTime) -> Result<RationalTime, CoreError> {
    boundary(|| {
        valid(raw)?; valid(offset)?;
        if raw.epoch != offset.epoch { return Err(CoreError::InvalidTime); }
        from_ratio(i128::from(raw.ticks) * i128::from(offset.scale)
            + i128::from(offset.ticks) * i128::from(raw.scale),
            u128::from(raw.scale) * u128::from(offset.scale), raw.epoch)
    })
}
#[uniffi::export]
pub fn presentation_target(schedule: ScheduleValues, at: CoreProgrammeTime) -> Result<RationalTime, CoreError> {
    boundary(|| {
        schedule.key.validate()?;
        if schedule.key.clock_domain != crate::clock_info().domain { return Err(CoreError::InvalidTime); }
        if schedule.axis.is_zero() || schedule.axis != at.axis || schedule.revision != at.revision {
            return Err(CoreError::InvalidIdentity);
        }
        if schedule.rate_num != 1 || schedule.rate_den != 1 { return Err(CoreError::Unsupported); }
        valid(schedule.anchor_programme)?; valid(at.time)?;
        if at.time.epoch != schedule.anchor_programme.epoch { return Err(CoreError::InvalidTime); }
        let den = i128::from(at.time.scale) * i128::from(schedule.anchor_programme.scale);
        let delta = i128::from(at.time.ticks) * i128::from(schedule.anchor_programme.scale)
            - i128::from(schedule.anchor_programme.ticks) * i128::from(at.time.scale);
        let anchor = i128::from(schedule.anchor_host_ns) + i128::from(schedule.target_delay_ns);
        let numerator = anchor.checked_mul(den)
            .and_then(|n| delta.checked_mul(1_000_000_000).and_then(|d| n.checked_add(d)))
            .ok_or(CoreError::Overflow)?;
        if numerator < 0 { return Err(CoreError::InvalidTime); }
        from_ratio(numerator, den as u128, 0)
    })
}

/// Exact native-render projection. Never round a programme value to microseconds.
pub(crate) fn subtract(a: RationalTime, b: RationalTime) -> Result<RationalTime, CoreError> {
    valid(a)?; valid(b)?;
    if a.epoch != b.epoch { return Err(CoreError::InvalidTime); }
    let numerator = i128::from(a.ticks).checked_mul(i128::from(b.scale))
        .and_then(|n| i128::from(b.ticks).checked_mul(i128::from(a.scale)).and_then(|v| n.checked_sub(v)))
        .ok_or(CoreError::Overflow)?;
    from_ratio(numerator, u128::from(a.scale) * u128::from(b.scale), a.epoch)
}
pub(crate) fn native_time(value: RationalTime) -> Result<RationalTime, CoreError> {
    let value = normalize_time(value)?;
    if value.epoch != 0 || value.scale > i32::MAX as u32 { return Err(CoreError::InvalidTime); }
    Ok(value)
}
