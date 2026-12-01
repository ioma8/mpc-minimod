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
const PAD_DEGREE: usize = 0x0261_2df0;
const LEVELS_CONTROLLER: usize = 0x01ba_31c0;
static LEVELS_CTOR: AtomicUsize = AtomicUsize::new(0);
static LEVELS_SETTINGS: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
static AFTER_PAD_DEGREE: AtomicUsize = AtomicUsize::new(0);

// The app's 16 Levels controller is built with its application-wide settings.
type LevelsCtor = extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize);

extern "C" fn levels_controller(
    this: usize,
    settings: usize,
    renderer: usize,
    levels_button: usize,
    arg5: usize,
    arg6: usize,
    arg7: usize,
    arg8: usize,
    arg9: usize,
) {
    // SAFETY: install publishes the original constructor with this ABI.
    let original: LevelsCtor = unsafe { core::mem::transmute(LEVELS_CTOR.load(Ordering::Relaxed)) };
    original(
        this,
        settings,
        renderer,
        levels_button,
        arg5,
        arg6,
        arg7,
        arg8,
        arg9,
    );
    LEVELS_SETTINGS.store(settings, Ordering::Release);
}

pub(crate) fn tune_active() -> bool {
    let settings = LEVELS_SETTINGS.load(Ordering::Acquire);
    let mut enabled = [0];
    settings != 0
        && image::read_u32(settings + 0x34) == Some(1) // Tune
        && image::read(settings + 0x373, &mut enabled)
        && enabled[0] & 1 != 0
}

// This site is inside the Tune renderer. w21 = pad degree, w2 = anchor.
// Shift the signed degree before the native provider applies its scale.
// x16/x17 are scratch at the following call, and the stock SUB preserves NZCV.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
#[unsafe(naked)]
unsafe extern "C" fn shift_pad_degree() {
    core::arch::naked_asm!(
        "sub w21, w21, w2",
        "adrp x16, {steps}",
        "add x16, x16, :lo12:{steps}",
        "ldr w16, [x16]",
        "add w21, w21, w16, lsl #3",
        "adrp x17, {resume}",
        "ldr x17, [x17, :lo12:{resume}]",
        "br x17",
        steps = sym crate::levels::OCTAVE,
        resume = sym AFTER_PAD_DEGREE,
    );
}

// The firmware image and register hook are available only on the device.
#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
extern "C" fn shift_pad_degree() {}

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
        || image::read_u32(base + PAD_DEGREE)? != 0x4b02_02b5
        || image::read_u32(base + PAD_DEGREE + 4)? != 0x97dd_cd87
        || image::read_u32(base + LEVELS_CONTROLLER)? != 0xd503_233f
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
        let original = hooks
            .prepare(LEVELS_CONTROLLER, levels_controller as *const () as usize)
            .ok()?;
        LEVELS_CTOR.store(original, Ordering::Relaxed);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        AFTER_PAD_DEGREE.store(base + PAD_DEGREE + 4, Ordering::Relaxed);
        hooks
            .prepare(PAD_DEGREE, shift_pad_degree as *const () as usize)
            .ok()?;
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
