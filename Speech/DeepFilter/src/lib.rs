//! Single serial owner for each channel. The ABI never retains caller buffers.
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use std::{
    ffi::{c_int, c_void},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
};

const FRAME: usize = 480;
const MODEL: &[u8] = include_bytes!("../DeepFilterNet3_onnx.tar.gz");

struct Engine {
    model: DfTract,
    // A failed or panicking operation requires a full reset before reuse.
    ready: bool,
}

#[no_mangle]
pub extern "C" fn tv_df_create() -> *mut c_void {
    catch_unwind(|| {
        let params = DfParams::from_bytes(MODEL).ok()?;
        let options = RuntimeParams::default_with_ch(1).with_thresholds(-15., 35., 35.);
        let model = DfTract::new(params, &options).ok()?;
        if (model.sr, model.hop_size, model.fft_size, model.lookahead) != (48000, FRAME, 960, 2) {
            return None;
        }
        Some(Box::into_raw(Box::new(Engine { model, ready: true })).cast())
    })
    .ok()
    .flatten()
    .unwrap_or(ptr::null_mut())
}

/// # Safety
/// `handle` is null or a live, exclusively owned handle from tv_df_create.
#[no_mangle]
pub unsafe extern "C" fn tv_df_destroy(handle: *mut c_void) {
    if !handle.is_null() {
        let _ = catch_unwind(|| drop(unsafe { Box::from_raw(handle.cast::<Engine>()) }));
    }
}

/// # Safety
/// `handle` is null or a live, exclusively owned handle from tv_df_create.
#[no_mangle]
pub unsafe extern "C" fn tv_df_reset(handle: *mut c_void) -> c_int {
    let Some(engine) = (unsafe { handle.cast::<Engine>().as_mut() }) else {
        return 0;
    };
    engine.ready =
        catch_unwind(AssertUnwindSafe(|| engine.model.reset_stream().is_ok())).unwrap_or(false);
    c_int::from(engine.ready)
}

/// # Safety
/// The handle must be live and exclusive. Non-null buffers must each reference
/// 480 aligned floats, input readable and output writable. In-place use is OK.
#[no_mangle]
pub unsafe extern "C" fn tv_df_frame(
    handle: *mut c_void,
    input: *const f32,
    output: *mut f32,
) -> c_int {
    let Some(engine) = (unsafe { handle.cast::<Engine>().as_mut() }) else {
        return 0;
    };
    if !engine.ready || input.is_null() || output.is_null() {
        return 0;
    }
    engine.ready = false;
    let mut enhanced = [0.0_f32; FRAME];
    let success = catch_unwind(AssertUnwindSafe(|| {
        let samples = unsafe { std::slice::from_raw_parts(input, FRAME) };
        if !samples.iter().all(|x| x.is_finite() && x.abs() <= 2.0) {
            return false;
        }
        let src = ArrayView2::from_shape((1, FRAME), samples).unwrap();
        let dst = ArrayViewMut2::from_shape((1, FRAME), &mut enhanced).unwrap();
        engine.model.process(src, dst).is_ok() && enhanced.iter().all(|x| x.is_finite())
    }))
    .unwrap_or(false);
    if success {
        unsafe { ptr::copy_nonoverlapping(enhanced.as_ptr(), output, FRAME) };
        engine.ready = true;
    }
    c_int::from(success)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_drains_tail_and_reset_is_reproducible() {
        // A short, deterministic voiced waveform followed by three empty hops.
        // Compare repeated windows on a single engine, including error recovery.
        let handle = tv_df_create();
        assert!(!handle.is_null());
        let run = || {
            let mut out = Vec::new();
            for hop in 0..33 {
                let mut frame = [0.0; FRAME];
                if hop < 30 {
                    for (i, x) in frame.iter_mut().enumerate() {
                        let t = (hop * FRAME + i) as f32 / 48000.;
                        let phase = std::f32::consts::TAU * t * (170. + 40. * t);
                        *x = 0.12 * phase.sin() + 0.04 * (phase * 4.).sin();
                    }
                }
                let ok = unsafe { tv_df_frame(handle, frame.as_ptr(), frame.as_mut_ptr()) };
                assert_eq!(ok, 1);
                assert!(frame.iter().all(|x| x.is_finite()));
                out.extend_from_slice(&frame);
            }
            out
        };
        let first = run();
        assert!(first[30 * FRAME..].iter().any(|x| x.abs() > 1.0e-7));
        assert_eq!(unsafe { tv_df_reset(handle) }, 1);
        assert_eq!(first, run());
        let mut sentinel = [0.75; FRAME];
        let bad = [f32::NAN; FRAME];
        assert_eq!(
            unsafe { tv_df_frame(handle, bad.as_ptr(), sentinel.as_mut_ptr()) },
            0
        );
        assert_eq!(sentinel, [0.75; FRAME]);
        assert_eq!(unsafe { tv_df_reset(handle) }, 1);
        assert_eq!(first, run());
        unsafe { tv_df_destroy(handle) };
    }
}
