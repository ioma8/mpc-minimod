//! Native scale registration for the 1.4 firmware.
use core::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
};
use mpc_sample_sdk::{
    hook::HookEngine,
    image::{self, Firmware},
};

static PROVIDER: AtomicUsize = AtomicUsize::new(0);
// The pad renderer looks up the scale on the same thread immediately before
// calling the pitch setter. UI lookups may run concurrently.
thread_local! { static MICRO: Cell<bool> = const { Cell::new(false) }; }
pub(crate) fn active() -> bool {
    MICRO.get()
}

extern "C" fn provider(index: i32) -> usize {
    // SAFETY: install publishes the selector trampoline before committing its hook.
    // The returned address references a firmware-owned, process-lifetime interval vector.
    let get: extern "C" fn(i32) -> usize =
        unsafe { core::mem::transmute(PROVIDER.load(Ordering::Relaxed)) };
    MICRO.set(index == 19);
    get(if index == 19 { 0 } else { index })
}

extern "C" fn turn(context: usize, delta: i32) {
    // SAFETY: each hooked control owns this settings pointer for the call.
    let settings = unsafe { *((context + 0x2c0) as *const usize) };
    // SAFETY: the firmware stores the aligned scale property at this offset.
    let current = unsafe { *((settings + 0x2a4) as *const i32) };
    let next = current.wrapping_add(delta).rem_euclid(20);
    // SAFETY: the stock wrappers tail-call this integer property setter.
    let set: extern "C" fn(usize, i32) =
        unsafe { core::mem::transmute(image::base() + 0x0144_1fe0) };
    set(settings + 0x288, next);
}

extern "C" fn step<const DELTA: i32>(context: usize, pressed: u32) {
    // SAFETY: both button wrappers read the input object through this control field.
    let input = unsafe { *((context + 0x110) as *const usize) };
    // SAFETY: this is the input mask byte used by the stock button wrappers.
    let masked = unsafe { *((input + 0x22a0) as *const u8) };
    if pressed & !u32::from(masked) & 1 != 0 {
        turn(context, DELTA);
    }
}

pub(crate) fn install() -> Option<()> {
    let firmware = Firmware::find()?;
    let base = firmware.base();
    if image::read_u64(base + 0x0762_55f0)? != (base + 0x04b5_eea0) as u64
        || image::read_u64(base + 0x0762_55f8)? != 0
        || image::read_u32(base + 0x01d8_6328)? != 0x7100_481f
        || image::read_u32(base + 0x01d8_63bc)? != 0xf100_4e7f
    {
        return None;
    }
    let mut hooks = HookEngine::new(firmware).ok()?;
    // SAFETY: the loader has verified this profile and calls on_start before
    // application threads. The selector and controls have the ABIs above.
    unsafe {
        let original = hooks
            .prepare(0x01d8_6410, provider as *const () as usize)
            .ok()?;
        PROVIDER.store(original, Ordering::Relaxed);
        for (site, callback) in [
            (0x01d0_8630, turn as *const ()),
            (0x01d0_8670, turn as *const ()),
            (0x01d0_86b0, step::<1> as *const ()),
            (0x01d0_8710, step::<-1> as *const ()),
        ] {
            hooks.prepare(site, callback as usize).ok()?;
        }
        hooks.seal().ok()?;
        let name = c"Microtonal".as_ptr() as usize;
        let slot = base + 0x0762_55f8;
        let last_index = base + 0x01d8_6328;
        let name_count = base + 0x01d8_63bc;
        if image::write(slot, &name.to_le_bytes())
            && image::write(last_index, &0x7100_4c1fu32.to_le_bytes())
            && image::write(name_count, &0xf100_527fu32.to_le_bytes())
            && hooks.commit().is_ok()
        {
            return Some(());
        }
        // Installation precedes scale lookups. Restore the original table bounds
        // before clearing its additional slot if any part of registration failed.
        let _ = image::write(name_count, &0xf100_4e7fu32.to_le_bytes());
        let _ = image::write(last_index, &0x7100_481fu32.to_le_bytes());
        let _ = image::write(slot, &0usize.to_le_bytes());
        hooks.abort();
    }
    None
}
