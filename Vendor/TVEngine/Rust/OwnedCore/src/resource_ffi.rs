//! The only foreign raw-pointer boundary. All payload state belongs to resource/ledger.
use crate::{boundary, resource, CoreError};
use std::mem::{align_of, offset_of, size_of};
use std::ptr;

#[repr(C)]
pub struct TVERustView {
    pub abi_major: u32, pub struct_size: u32, pub lease: u64,
    pub data: *const u8, pub length: u64,
}
const _: () = assert!(size_of::<TVERustView>() == 32);
const _: () = assert!(offset_of!(TVERustView, data) == 16);
fn status(f: impl FnOnce() -> Result<(), CoreError>) -> i32 {
    match boundary(f) { Ok(()) => 0, Err(e) => e as i32 }
}
fn abi(value: u32) -> Result<(), CoreError> {
    if value == 1 { Ok(()) } else { Err(CoreError::WrongAbi) }
}
fn aligned<T>(pointer: *const T) -> bool {
    !pointer.is_null() && (pointer as usize) % align_of::<T>() == 0
}
unsafe fn output(out: *mut u64, f: impl FnOnce() -> Result<u64, CoreError>) -> Result<(), CoreError> {
    if !aligned(out) { return Err(CoreError::InvalidIdentity); }
    ptr::write(out, 0);
    ptr::write(out, f()?);
    Ok(())
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_resource_abi(out: *mut u32) -> i32 {
    status(|| {
        if !aligned(out) { return Err(CoreError::InvalidIdentity); }
        ptr::write(out, 1); Ok(())
    })
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_clock_now_ns(out: *mut u64) -> i32 {
    status(|| output(out, || Ok(crate::clock_now_ns())))
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_buffer_create(version: u32, scope: u64, capacity: u64, now_ns: u64, out: *mut u64) -> i32 {
    status(|| output(out, || { abi(version)?; resource::create(scope, capacity, now_ns) }))
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_buffer_append(version: u32, buffer: u64, source: *const u8, length: u64, now_ns: u64) -> i32 {
    status(|| {
        abi(version)?;
        let count = usize::try_from(length).map_err(|_| CoreError::Overflow)?;
        resource::append_pointer(buffer, source, count, now_ns)
    })
}
// A transport hint only. The sealed body remains authoritative for parser dispatch.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_buffer_live_hint(version: u32, buffer: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        use crate::probe::Kind;
        Ok(match crate::probe::buffer(buffer, None)? {
            Kind::Ts => 1,
            Kind::Flv => 2,
            Kind::Mkv => 3,
            Kind::IsoBmff => 4,
            Kind::ElementaryAudio => 5,
            _ => 0,
        })
    }))
}
#[no_mangle]
pub extern "C" fn tve_rust_buffer_seal(version: u32, buffer: u64, length: u64, now_ns: u64) -> i32 {
    status(|| { abi(version)?; resource::seal(buffer, length, now_ns) })
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_buffer_lease(version: u32, buffer: u64, offset: u64, length: u64, now_ns: u64, out: *mut u64) -> i32 {
    status(|| output(out, || { abi(version)?; resource::lease(buffer, offset, length, now_ns) }))
}
#[no_mangle]
pub extern "C" fn tve_rust_buffer_release(version: u32, buffer: u64) -> i32 {
    status(|| { abi(version)?; resource::release(buffer, false, None) })
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_lease_clone(version: u32, lease: u64, now_ns: u64, out: *mut u64) -> i32 {
    status(|| output(out, || { abi(version)?; resource::clone_lease(lease, now_ns) }))
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_lease_view(version: u32, lease: u64, out: *mut TVERustView) -> i32 {
    status(|| {
        if out.is_null() || (out as usize) % 8 != 0 { return Err(CoreError::InvalidIdentity); }
        // Read only the eight-byte prefix. Never form a reference to a full short struct.
        let header = out.cast::<u32>();
        let major = ptr::read(header);
        let declared = ptr::read(header.add(1));
        if declared < 32 { return Err(CoreError::Extent); }
        if declared != 32 || major != 1 { return Err(CoreError::WrongAbi); }
        ptr::addr_of_mut!((*out).lease).write(0);
        ptr::addr_of_mut!((*out).data).write(ptr::null());
        ptr::addr_of_mut!((*out).length).write(0);
        abi(version)?;
        let (data, length) = resource::view(lease)?;
        ptr::addr_of_mut!((*out).lease).write(lease);
        ptr::addr_of_mut!((*out).data).write(data);
        ptr::addr_of_mut!((*out).length).write(length as u64);
        Ok(())
    })
}
#[no_mangle]
pub extern "C" fn tve_rust_lease_release(version: u32, lease: u64) -> i32 {
    status(|| { abi(version)?; resource::release(lease, true, None) })
}
#[no_mangle]
pub extern "C" fn tve_rust_host_lease_return(version: u32, lease: u64, kind: u32) -> i32 {
    status(|| { abi(version)?; resource::release(lease, true, Some(kind)) })
}

/// Explicit C value layout; never cast a UniFFI/Rust ScopeKey to this type.
#[repr(C)]
pub struct TVERustScopeKey {
    pub source_hi: u64, pub source_lo: u64, pub source_generation: u64,
    pub request_hi: u64, pub request_lo: u64, pub host_generation: u64,
    pub clock_domain_hi: u64, pub clock_domain_lo: u64,
}
const _: () = assert!(size_of::<TVERustScopeKey>() == 64);
unsafe fn media_key(version: u32, key: *const TVERustScopeKey, bytes: u32) -> Result<crate::ScopeKey, CoreError> {
    abi(version)?;
    if crate::CAPS & 0x80 == 0 { return Err(CoreError::MissingCapability); }
    if bytes != 64 || !aligned(key) { return Err(CoreError::InvalidIdentity); }
    let key = &*key;
    Ok(crate::ScopeKey {
        source: crate::Id128 { hi: key.source_hi, lo: key.source_lo }, source_generation: key.source_generation,
        request: crate::Id128 { hi: key.request_hi, lo: key.request_lo }, host_generation: key.host_generation,
        clock_domain: crate::Id128 { hi: key.clock_domain_hi, lo: key.clock_domain_lo },
    })
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_media_block_admit(version: u32, scope: u64, key: *const TVERustScopeKey,
    key_size: u32, token: u64, lease: u64, bytes: u32, now_ns: u64) -> i32 {
    status(|| crate::media::block_admit(scope, media_key(version, key, key_size)?, token, lease, bytes, now_ns))
}
#[no_mangle]
pub unsafe extern "C" fn tve_rust_media_block_finish(version: u32, scope: u64, key: *const TVERustScopeKey,
    key_size: u32, token: u64, lease: u64, bytes: u32, return_status: i32) -> i32 {
    status(|| crate::media::block_finish(scope, media_key(version, key, key_size)?, token, lease, bytes, return_status))
}

#[no_mangle]
pub extern "C" fn tve_rust_recognition_window(version: u32, scope: u64, millis: u32) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::recognition_window(scope, millis)
    })
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_final_drain(version: u32, scope: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::final_drain(scope)
    }))
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_ts_retry(version: u32, scope: u64, request: u64, action: u32, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::ts_retry(scope, request, action)
    }))
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_slow_video_recovery_rate(version: u32, scope: u64, request: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::slow_video_recovery_rate(scope, request)
    }))
}

#[no_mangle]
pub extern "C" fn tve_rust_set_retry_start_rate(version: u32, scope: u64, rate: u64) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::set_retry_start_rate(scope, rate)
    })
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_abr_deadline(version: u32, scope: u64, request: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::abr_probe(scope, request, 0)
    }))
}

#[no_mangle]
pub extern "C" fn tve_rust_abr_probe(version: u32, scope: u64, request: u64, action: u32) -> i32 {
    status(|| {
        abi(version)?;
        if action == 0 { return Err(CoreError::InvalidState); }
        crate::media::abr_probe(scope, request, action).map(|_| ())
    })
}

#[no_mangle]
pub extern "C" fn tve_rust_note_cached_ts_tail(version: u32, scope: u64, total: u64) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::note_cached_ts_tail(scope, total)
    })
}

#[no_mangle]
pub extern "C" fn tve_rust_translation_preroll(version: u32, scope: u64, deadline: u64) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::translation_preroll(scope, (deadline != 0).then_some(deadline))
    })
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_cached_ts_tail_deadline(version: u32, scope: u64, request: u64,
    out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::cached_ts_tail_deadline(scope, request)
    }))
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_ts_prefix_bytes(version: u32, scope: u64, request: u64,
    total: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::ts_prefix_bytes(scope, request, total)
    }))
}

// A synchronous, caller-owned cache page. Zero seconds restores, positive values snapshot.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_playback_history(version: u32, handle: u64, stable: u64,
    page: *mut u8, length: u64) -> i32 {
    status(|| {
        abi(version)?;
        if page.is_null() || length != 4096 { return Err(CoreError::Extent); }
        crate::media::playback_history(handle, stable, std::slice::from_raw_parts_mut(page, 4096))
    })
}

/// Fixed diagnostic record for an earlier accepted video sample.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_frame_source(version: u32, scope: u64, token: u64,
    out: *mut i64, length: u64) -> i32 {
    status(|| {
        abi(version)?;
        if length != 9 || !aligned(out) { return Err(CoreError::Extent); }
        let fields = crate::media::frame_source(scope, token)?;
        ptr::copy_nonoverlapping(fields.as_ptr(), out, fields.len());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn tve_rust_discard_decoded_video(version: u32, scope: u64, token: u64) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::discard_decoded_video(scope, token)
    })
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_startup_ts_url(version: u32, scope: u64, request: u64,
    out: *mut u8, capacity: u64) -> i32 {
    status(|| {
        abi(version)?;
        if out.is_null() || capacity == 0 { return Err(CoreError::Extent); }
        out.write(0);
        let text = crate::media::startup_ts_url(scope, request)?;
        if capacity <= text.len() as u64 { return Err(CoreError::Extent); }
        ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_split_startup_plan(version: u32, scope: u64, request: u64,
    out: *mut u8, capacity: u64) -> i32 {
    status(|| {
        abi(version)?;
        if out.is_null() || capacity == 0 { return Err(CoreError::Extent); }
        out.write(0);
        let text = crate::media::split_startup_plan(scope, request)?;
        if capacity <= text.len() as u64 { return Err(CoreError::Extent); }
        ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
        Ok(())
    })
}

/// Copy a bounded UTF-8 descriptor to host memory. Never expose borrowed strings.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_subtitle_source(version: u32, scope: u64, out: *mut u8, capacity: u64) -> i32 {
    status(|| {
        abi(version)?;
        let text = crate::media::subtitle_source(scope)?;
        if out.is_null() || capacity <= text.len() as u64 { return Err(CoreError::Extent); }
        ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
        Ok(())
    })
}

/// Copy a bounded UTF-8 JSON descriptor of available HLS audio tracks and the selected URL.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_audio_tracks(version: u32, scope: u64, out: *mut u8, capacity: u64) -> i32 {
    status(|| {
        abi(version)?;
        let text = crate::media::audio_tracks(scope)?;
        if out.is_null() || capacity <= text.len() as u64 { return Err(CoreError::Extent); }
        ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
        Ok(())
    })
}

/// Switch the active HLS audio track by 0-based index within the active variant's audio group.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_select_audio_track(version: u32, scope: u64, index: u32) -> i32 {
    status(|| {
        abi(version)?;
        crate::media::select_audio_track(scope, index as usize)
    })
}

/// Query total media duration in milliseconds (0 for live or unknown duration).
#[no_mangle]
pub unsafe extern "C" fn tve_rust_media_duration_ms(version: u32, scope: u64, out_ms: *mut u64) -> i32 {
    status(|| output(out_ms, || {
        abi(version)?;
        crate::media::media_duration_ms(scope)
    }))
}

/// Seek a seekable container (e.g. progressive MP4) to the nearest keyframe at or before target_ms,
/// returning the exact byte offset the host transport should reposition to.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_media_seek_ms(version: u32, scope: u64, target_ms: u64, out_byte_offset: *mut u64) -> i32 {
    status(|| output(out_byte_offset, || {
        abi(version)?;
        crate::media::media_seek_ms(scope, target_ms)
    }))
}

/// The host retains its descriptor until this synchronous call returns.
#[no_mangle]
pub unsafe extern "C" fn tve_rust_local_index(version: u32, scope: u64, request: u64, fd: i32, target: u64, out: *mut u64) -> i32 {
    use std::os::fd::{FromRawFd, OwnedFd};
    status(|| output(out, || {
        abi(version)?;
        let copy = unsafe { libc::dup(fd) };
        if copy < 0 { return Err(CoreError::InvalidHandle); }
        let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(copy) });
        crate::media::prepare_local(scope, request, &file, target)
    }))
}

#[no_mangle]
pub unsafe extern "C" fn tve_rust_local_seekable(version: u32, scope: u64, out: *mut u64) -> i32 {
    status(|| output(out, || {
        abi(version)?;
        crate::media::local_seekable(scope)
    }))
}
