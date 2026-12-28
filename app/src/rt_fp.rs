//! Floating-point mode for the audio callback (#121).
//!
//! Filter memories and feedback lines decay towards zero after loud material stops. On x86
//! the last steps of that decay are subnormal numbers, which the CPU handles far more slowly
//! than normal ones: a reverb or echo tail fading into silence can then cost several times
//! its normal CPU and push a small buffer past its deadline. Flushing subnormals to zero
//! (FTZ, and DAZ for inputs) on the audio thread removes that cost. The change in the
//! signal is below -750 dB.
//!
//! `DenormalsFlushed::enter` sets the mode for one callback and restores the thread's
//! previous mode when dropped, so code that shares the thread is unaffected.

/// Flush-to-zero for the lifetime of the guard on this thread.
pub(crate) struct DenormalsFlushed {
    #[cfg_attr(
        not(any(target_arch = "x86_64", target_arch = "aarch64")),
        allow(dead_code)
    )]
    previous: u64,
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use std::arch::asm;

    /// MXCSR: FTZ (bit 15) and DAZ (bit 6).
    const FLUSH: u32 = (1 << 15) | (1 << 6);

    pub fn enter() -> u64 {
        let mut csr: u32 = 0;
        // SAFETY: STMXCSR stores the 32-bit SSE control/status register into the local
        // variable whose address is passed; it touches no other memory. SSE is part of the
        // x86_64 baseline.
        unsafe { asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack, preserves_flags)) };
        let flushed = csr | FLUSH;
        if flushed != csr {
            // SAFETY: LDMXCSR loads a value read from the register itself with only the FTZ
            // and DAZ mode bits added, which are valid on every x86_64 CPU; no exception
            // masks or reserved bits change.
            unsafe { asm!("ldmxcsr [{}]", in(reg) &flushed, options(nostack, preserves_flags)) };
        }
        u64::from(csr)
    }

    pub fn restore(previous: u64) {
        let csr = previous as u32;
        // SAFETY: restores the exact value read by `enter` on this thread.
        unsafe { asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack, preserves_flags)) };
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use std::arch::asm;

    /// FPCR: FZ (bit 24).
    const FLUSH: u64 = 1 << 24;

    pub fn enter() -> u64 {
        let fpcr: u64;
        // SAFETY: reading FPCR has no side effects and is allowed at EL0.
        unsafe { asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags)) };
        if fpcr & FLUSH == 0 {
            // SAFETY: writes back the register's own value with only the FZ mode bit set,
            // which EL0 may change; rounding and exception settings are unchanged.
            unsafe {
                asm!("msr fpcr, {}", in(reg) fpcr | FLUSH, options(nomem, nostack, preserves_flags))
            };
        }
        fpcr
    }

    pub fn restore(previous: u64) {
        // SAFETY: restores the exact value read by `enter` on this thread.
        unsafe { asm!("msr fpcr, {}", in(reg) previous, options(nomem, nostack, preserves_flags)) };
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod arch {
    pub fn enter() -> u64 {
        0
    }

    pub fn restore(_: u64) {}
}

impl DenormalsFlushed {
    #[inline]
    pub(crate) fn enter() -> Self {
        DenormalsFlushed {
            previous: arch::enter(),
        }
    }
}

impl Drop for DenormalsFlushed {
    #[inline]
    fn drop(&mut self) {
        arch::restore(self.previous);
    }
}

#[cfg(test)]
mod tests {
    use super::DenormalsFlushed;
    use std::hint::black_box;

    /// The smallest normal f32 halved: a subnormal number.
    fn subnormal() -> f32 {
        black_box(f32::MIN_POSITIVE) * black_box(0.5)
    }

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn subnormal_results_are_zero_inside_the_guard_and_return_after_it() {
        assert!(
            subnormal() > 0.0 && !subnormal().is_normal(),
            "subnormals are kept by default"
        );
        {
            let _flushed = DenormalsFlushed::enter();
            assert_eq!(subnormal(), 0.0, "flushed to zero inside the guard");
            // Normal arithmetic is unchanged.
            assert_eq!(black_box(0.25f32) * black_box(0.5), 0.125);
            {
                let _nested = DenormalsFlushed::enter();
                assert_eq!(subnormal(), 0.0);
            }
            assert_eq!(subnormal(), 0.0, "an inner guard restores the outer mode");
        }
        assert!(subnormal() > 0.0, "the thread's previous mode is restored");
    }
}
