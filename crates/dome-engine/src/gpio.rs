//! GPIO is proxying, not board emulation.
//!
//! A [`GpioBroker`] exposes a declared set of host GPIO lines to a guest. Each guest operation
//! names a guest line; the broker finds its [`GpioAperture`], translates the guest line to the
//! aperture's host line, checks the declared direction, and applies the configured write rate
//! limit before calling the host-side [`GpioBackend`]. There is no register-level SoC GPIO
//! emulation, no board layout, and no Raspberry Pi compatibility claim: the guest never gets raw
//! registers, only the lines an explicit aperture exposes.
//!
//! # Current gaps
//!
//! This is the broker model, not a working host pin access path yet:
//!
//! - **No libgpiod host backend.** libgpiod is absent on this build host, so the module builds no
//!   libgpiod dependency or FFI; [`MemoryGpioBackend`] is the only backend in the tree. Real host
//!   pin access through libgpiod is a documented gap, not an implemented capability.
//! - **No virtual GPIO chip for the guest.** The engine has no virtio-gpio device, so a running
//!   chamber does not yet reach this broker. A future guest transport will call the guest-side
//!   methods below.
//!
//! Per `.rules/apertures.md`, GPIO support is proxying via a broker; board emulation is out of
//! scope.
//!
//! # Enforcement
//!
//! - An output-only line can be written but not read; an input-only line can be read but not
//!   written; a bidirectional line allows both. A refusal is a typed [`GpioError`] and happens
//!   before the backend is called.
//! - A line with `rate_limit_hz = hz` refuses a write that arrives less than `1 / hz` seconds
//!   after the last accepted write. The limit applies to writes only, not reads. A refused write
//!   does not move the window; only an accepted backend write does.
//! - A guest line with no aperture is refused with [`GpioError::UnknownGuestLine`].
//! - Two apertures may not claim the same guest line: construction refuses with
//!   [`GpioError::DuplicateGuestLine`] rather than silently picking one.
//!
//! Time comes from a [`GpioClock`]. [`GpioBroker::new`] uses the monotonic clock;
//! [`GpioBroker::with_clock`] accepts a test clock so rate-limit tests advance time instead of
//! sleeping.

use std::collections::BTreeMap;
use std::time::Instant;

use dome_core::{AperturePolicy, GpioAperture, GpioDirection};

/// Nanoseconds in the rate-limit window numerator.
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// A refused or failed GPIO operation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GpioError {
    /// No aperture declares this guest line.
    #[error("guest GPIO line {guest_line} is not exposed by any aperture")]
    UnknownGuestLine { guest_line: u16 },
    /// The line is output-only, so a read is refused.
    #[error(
        "guest GPIO line {} is {} only; reading is refused",
        .guest_line,
        .direction.as_str()
    )]
    ReadRefused {
        guest_line: u16,
        direction: GpioDirection,
    },
    /// The line is input-only, so a write is refused.
    #[error(
        "guest GPIO line {} is {} only; writing is refused",
        .guest_line,
        .direction.as_str()
    )]
    WriteRefused {
        guest_line: u16,
        direction: GpioDirection,
    },
    /// The write arrived inside the aperture's rate-limit window.
    #[error("guest GPIO line {guest_line} is rate limited to {rate_hz} Hz; write refused")]
    RateLimited { guest_line: u16, rate_hz: u16 },
    /// Two apertures claim the same guest line, so the broker cannot key it unambiguously.
    #[error("guest GPIO line {guest_line} is claimed by more than one aperture")]
    DuplicateGuestLine { guest_line: u16 },
    /// The host backend failed while acting on a host line.
    #[error("GPIO backend failed on host line {host_line}: {message}")]
    Backend { host_line: String, message: String },
}

/// The host side of the broker: the line operations a real GPIO controller provides.
///
/// `host_line` is the aperture's host identifier as written, for example `gpiochip1:22`, so a
/// libgpiod backend knows both the chip and the line. The broker has already enforced the guest
/// line's direction and write rate limit before calling these methods.
pub trait GpioBackend {
    /// Drive `host_line` to `value`.
    ///
    /// # Errors
    /// Returns [`GpioError::Backend`] when the host line cannot be driven.
    fn set(&mut self, host_line: &str, value: bool) -> Result<(), GpioError>;

    /// Sample the current level of `host_line`.
    ///
    /// # Errors
    /// Returns [`GpioError::Backend`] when the host line cannot be read.
    fn get(&mut self, host_line: &str) -> Result<bool, GpioError>;
}

/// A [`GpioBackend`] held in memory, for tests and for hosts without a real GPIO chip.
///
/// Unseen lines read as `false`. The map is keyed by the full host identifier, which lets a test
/// observe that a guest line was translated to the right host line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemoryGpioBackend {
    lines: BTreeMap<String, bool>,
}

impl MemoryGpioBackend {
    /// A backend with no host line set.
    pub const fn new() -> Self {
        Self {
            lines: BTreeMap::new(),
        }
    }

    /// The value last stored for `host_line`, or `None` if it was never touched.
    pub fn value(&self, host_line: &str) -> Option<bool> {
        self.lines.get(host_line).copied()
    }
}

impl GpioBackend for MemoryGpioBackend {
    fn set(&mut self, host_line: &str, value: bool) -> Result<(), GpioError> {
        self.lines.insert(host_line.to_owned(), value);
        Ok(())
    }

    fn get(&mut self, host_line: &str) -> Result<bool, GpioError> {
        Ok(self.lines.get(host_line).copied().unwrap_or(false))
    }
}

/// A source of [`Instant`]s for rate limiting, so tests can advance time without sleeping.
pub trait GpioClock {
    /// The current instant. A production clock must not move backwards.
    fn now(&self) -> Instant;
}

/// The monotonic clock used by [`GpioBroker::new`] and [`GpioBroker::from_policy`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MonotonicClock;

impl GpioClock for MonotonicClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// One declared line and the time of its last accepted write.
struct Line {
    aperture: GpioAperture,
    last_write: Option<Instant>,
}

/// A guest's view of the GPIO lines an [`AperturePolicy`] exposes.
///
/// The broker owns the configured [`GpioAperture`]s and a [`GpioBackend`]. It keys lines by guest
/// line number; each operation resolves that number to the aperture's host line. Only declared
/// guest lines exist: there is no fallback to a host line or a chip-wide default.
pub struct GpioBroker<B: GpioBackend, C: GpioClock = MonotonicClock> {
    backend: B,
    lines: BTreeMap<u16, Line>,
    clock: C,
}

impl<B: GpioBackend> GpioBroker<B, MonotonicClock> {
    /// Build a broker from the declared apertures, using the monotonic clock.
    ///
    /// # Errors
    /// Returns [`GpioError::DuplicateGuestLine`] if two apertures claim the same guest line.
    pub fn new(
        backend: B,
        apertures: impl IntoIterator<Item = GpioAperture>,
    ) -> Result<Self, GpioError> {
        Self::with_clock(backend, apertures, MonotonicClock)
    }

    /// Build a broker from a policy's GPIO apertures, using the monotonic clock.
    ///
    /// # Errors
    /// Returns [`GpioError::DuplicateGuestLine`] if two apertures claim the same guest line.
    pub fn from_policy(backend: B, policy: &AperturePolicy) -> Result<Self, GpioError> {
        Self::new(backend, policy.gpio().iter().cloned())
    }
}

impl<B: GpioBackend, C: GpioClock> GpioBroker<B, C> {
    /// Build a broker with an explicit clock, for deterministic rate-limit tests.
    ///
    /// # Errors
    /// Returns [`GpioError::DuplicateGuestLine`] if two apertures claim the same guest line.
    pub fn with_clock(
        backend: B,
        apertures: impl IntoIterator<Item = GpioAperture>,
        clock: C,
    ) -> Result<Self, GpioError> {
        let mut lines = BTreeMap::new();
        for aperture in apertures {
            let guest_line = aperture.guest_line();
            let line = Line {
                aperture,
                last_write: None,
            };
            if lines.insert(guest_line, line).is_some() {
                return Err(GpioError::DuplicateGuestLine { guest_line });
            }
        }
        Ok(Self {
            backend,
            lines,
            clock,
        })
    }

    /// Sample the guest line by reading its host line.
    ///
    /// # Errors
    /// - [`GpioError::UnknownGuestLine`] if no aperture declares `guest_line`.
    /// - [`GpioError::ReadRefused`] if the aperture is output-only.
    /// - [`GpioError::Backend`] if the host backend fails.
    pub fn read(&mut self, guest_line: u16) -> Result<bool, GpioError> {
        let line = self
            .lines
            .get(&guest_line)
            .ok_or(GpioError::UnknownGuestLine { guest_line })?;
        let direction = line.aperture.direction();
        match direction {
            GpioDirection::Output => Err(GpioError::ReadRefused {
                guest_line,
                direction,
            }),
            GpioDirection::Input | GpioDirection::Bidirectional => {
                self.backend.get(line.aperture.host_line())
            }
        }
    }

    /// Drive the guest line by writing its host line.
    ///
    /// A write is refused before reaching the backend if the line is input-only, or if it is
    /// inside the aperture's rate-limit window. A refused write does not move the window, and
    /// neither does a backend failure.
    ///
    /// # Errors
    /// - [`GpioError::UnknownGuestLine`] if no aperture declares `guest_line`.
    /// - [`GpioError::WriteRefused`] if the aperture is input-only.
    /// - [`GpioError::RateLimited`] if less than `1 / rate_limit_hz` seconds have passed since
    ///   the last accepted write.
    /// - [`GpioError::Backend`] if the host backend fails.
    pub fn write(&mut self, guest_line: u16, value: bool) -> Result<(), GpioError> {
        let line = self
            .lines
            .get(&guest_line)
            .ok_or(GpioError::UnknownGuestLine { guest_line })?;
        let direction = line.aperture.direction();
        match direction {
            GpioDirection::Input => {
                return Err(GpioError::WriteRefused {
                    guest_line,
                    direction,
                });
            }
            GpioDirection::Output | GpioDirection::Bidirectional => {}
        }

        let rate_limit_hz = line.aperture.rate_limit_hz();
        let now = rate_limit_hz.map(|_| self.clock.now());
        if let (Some(rate_hz), Some(recorded), Some(last)) = (rate_limit_hz, now, line.last_write)
            && !window_open(last, recorded, rate_hz)
        {
            return Err(GpioError::RateLimited {
                guest_line,
                rate_hz,
            });
        }

        self.backend.set(line.aperture.host_line(), value)?;
        if let (Some(recorded), Some(line)) = (now, self.lines.get_mut(&guest_line)) {
            line.last_write = Some(recorded);
        }
        Ok(())
    }

    /// The declared direction of a guest line.
    ///
    /// # Errors
    /// Returns [`GpioError::UnknownGuestLine`] if no aperture declares `guest_line`.
    pub fn direction(&self, guest_line: u16) -> Result<GpioDirection, GpioError> {
        self.lines
            .get(&guest_line)
            .map(|line| line.aperture.direction())
            .ok_or(GpioError::UnknownGuestLine { guest_line })
    }

    /// The host backend, for tests to observe the host side.
    pub fn backend(&self) -> &B {
        &self.backend
    }
}

/// Whether at least `1 / rate_hz` seconds have passed since `last`.
///
/// A clock that moved backwards is treated as too soon. Comparing in nanoseconds keeps the
/// boundary exact without floating point: `elapsed * rate_hz >= 1 s`.
fn window_open(last: Instant, now: Instant, rate_hz: u16) -> bool {
    let Some(elapsed) = now.checked_duration_since(last) else {
        return false;
    };
    elapsed.as_nanos() * u128::from(rate_hz) >= NANOS_PER_SECOND
}
