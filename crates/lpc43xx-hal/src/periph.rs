// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Ownership tokens: one zero-sized value per peripheral block, handed out once.
//!
//! Like svd2rust's `Peripherals::take`, but per block: `Gpdma::take()` returns `Some` the first
//! time and `None` after, so two drivers cannot own the same block. The drivers' owning
//! constructors (`Gpdma::own`, `Ssp::own`, `Uart::own`, …) take the token by value.
//!
//! The older constructors (`Gpdma::new`, `Ssp::ssp0`, `Uart::new`, …) still work; they mark
//! the block taken (without failing), so a later `take()` of the same block returns `None`.
//!
//! The flags are per core (each core image has its own statics): ownership between the M4 and
//! the M0 is the firmware's split, not checked here.
use core::sync::atomic::{AtomicBool, Ordering};

/// Set `flag`; whether it was clear before (the caller now owns the block).
// TRLC-LINKS: REQ-SDK-117
fn claim(flag: &AtomicBool) -> bool {
    #[cfg(target_has_atomic = "8")]
    {
        !flag.swap(true, Ordering::AcqRel)
    }
    #[cfg(not(target_has_atomic = "8"))]
    {
        // Armv6-M (the M0 core): no read-modify-write atomics; a critical section instead.
        cortex_m::interrupt::free(|_| {
            if flag.load(Ordering::Relaxed) {
                false
            } else {
                flag.store(true, Ordering::Relaxed);
                true
            }
        })
    }
}

macro_rules! tokens {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Debug)]
        pub struct $name(());

        impl $name {
            fn flag() -> &'static AtomicBool {
                static TAKEN: AtomicBool = AtomicBool::new(false);
                &TAKEN
            }
            /// The block, the first time only.
            pub fn take() -> Option<Self> {
                claim(Self::flag()).then_some(Self(()))
            }
            /// The block without the check.
            ///
            /// # Safety
            /// No other driver may use the block at the same time.
            pub unsafe fn steal() -> Self {
                Self::flag().store(true, Ordering::Relaxed);
                Self(())
            }
            /// Mark the block taken (used by the unchecked constructors).
            #[allow(dead_code, reason = "blocks without an unchecked constructor")]
            pub(crate) fn mark() {
                Self::flag().store(true, Ordering::Relaxed);
            }
            /// Whether the block has been handed out.
            pub fn is_taken() -> bool {
                Self::flag().load(Ordering::Relaxed)
            }
        }
    )*};
}

tokens! {
    /// GPDMA controller (UM10503 ch. 20).
    Gpdma,
    /// SSP0 (0x4008_3000).
    Ssp0,
    /// SSP1 (0x400C_5000).
    Ssp1,
    /// TIMER0.
    Timer0,
    /// TIMER1.
    Timer1,
    /// TIMER2.
    Timer2,
    /// TIMER3.
    Timer3,
    /// USART0.
    Usart0,
    /// UART1.
    Uart1,
    /// USART2.
    Usart2,
    /// USART3.
    Usart3,
    /// LCD controller.
    Lcd,
    /// SD/MMC controller.
    Sdmmc,
    /// USB0 device controller.
    Usb0,
    /// ADC0.
    Adc0,
    /// ADC1.
    Adc1,
    /// Windowed watchdog.
    Wwdt,
    /// I2S0.
    I2s0,
    /// I2S1.
    I2s1,
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-117
    #[test]
    fn take_once_per_block() {
        assert!(!Adc1::is_taken());
        let a = Adc1::take();
        assert!(a.is_some());
        assert!(Adc1::take().is_none());
        assert!(Adc1::is_taken());
        // Other blocks are independent.
        assert!(I2s1::take().is_some());
        Usart3::mark();
        assert!(Usart3::take().is_none());
    }
}
