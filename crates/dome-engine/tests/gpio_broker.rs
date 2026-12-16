//! The GPIO broker: direction checks, write rate limiting, and guest-to-host line mapping.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dome_core::{AperturePolicy, GpioAperture, GpioDirection};
use dome_engine::gpio::{GpioBackend, GpioBroker, GpioClock, GpioError, MemoryGpioBackend};

/// A clock the test moves by hand, so rate limiting never sleeps.
#[derive(Debug, Clone)]
struct ManualClock {
    now: Rc<Cell<Instant>>,
}

impl ManualClock {
    fn new() -> Self {
        Self {
            now: Rc::new(Cell::new(Instant::now())),
        }
    }

    fn advance(&self, by: Duration) {
        self.now.set(self.now.get() + by);
    }
}

impl GpioClock for ManualClock {
    fn now(&self) -> Instant {
        self.now.get()
    }
}

fn aperture(guest_line: u16, host_line: &str, direction: GpioDirection) -> GpioAperture {
    GpioAperture::new("line", "gpiochip0", guest_line, host_line, direction)
        .expect("valid aperture")
}

#[test]
fn reading_an_output_only_line_is_refused() {
    let aperture = aperture(17, "gpiochip0:17", GpioDirection::Output);
    let mut broker = GpioBroker::new(MemoryGpioBackend::new(), [aperture]).expect("broker");

    assert_eq!(
        broker.read(17),
        Err(GpioError::ReadRefused {
            guest_line: 17,
            direction: GpioDirection::Output,
        })
    );
}

#[test]
fn writing_an_input_only_line_is_refused() {
    let aperture = aperture(2, "gpiochip1:5", GpioDirection::Input);
    let mut broker = GpioBroker::new(MemoryGpioBackend::new(), [aperture]).expect("broker");

    assert_eq!(
        broker.write(2, true),
        Err(GpioError::WriteRefused {
            guest_line: 2,
            direction: GpioDirection::Input,
        })
    );
    assert_eq!(
        broker.backend().value("gpiochip1:5"),
        None,
        "a refused write must not reach the host line"
    );
}

#[test]
fn a_bidirectional_line_reads_and_writes() {
    let aperture = aperture(3, "gpiochip1:22", GpioDirection::Bidirectional);
    let mut broker = GpioBroker::new(MemoryGpioBackend::new(), [aperture]).expect("broker");

    assert!(!broker.read(3).expect("initial value is low"));
    broker.write(3, true).expect("write accepted");
    assert!(broker.read(3).expect("read after write"));
    broker.write(3, false).expect("write accepted");
    assert!(!broker.read(3).expect("read after write"));
}

#[test]
fn a_rate_limited_line_refuses_a_too_fast_write_and_accepts_after_the_window() {
    let clock = ManualClock::new();
    let aperture = aperture(17, "gpiochip0:17", GpioDirection::Bidirectional)
        .with_rate_limit_hz(10)
        .expect("rate limit");
    let mut broker = GpioBroker::with_clock(MemoryGpioBackend::new(), [aperture], clock.clone())
        .expect("broker");

    broker.write(17, true).expect("first write is accepted");
    assert!(
        broker.read(17).expect("reads are not rate limited"),
        "the write reached the host line"
    );
    assert_eq!(
        broker.write(17, false),
        Err(GpioError::RateLimited {
            guest_line: 17,
            rate_hz: 10,
        }),
        "a second write 0 ms later is refused"
    );

    clock.advance(Duration::from_millis(99));
    assert_eq!(
        broker.write(17, false),
        Err(GpioError::RateLimited {
            guest_line: 17,
            rate_hz: 10,
        }),
        "99 ms is still inside the 100 ms window"
    );

    clock.advance(Duration::from_millis(1));
    broker
        .write(17, false)
        .expect("a write accepted at exactly 100 ms");
    assert!(
        !broker
            .read(17)
            .expect("the accepted write reached the line")
    );
}

#[test]
fn direction_reports_what_the_aperture_declared() {
    let apertures = [
        aperture(1, "gpiochip0:1", GpioDirection::Output),
        aperture(2, "gpiochip0:2", GpioDirection::Input),
        aperture(3, "gpiochip0:3", GpioDirection::Bidirectional),
    ];
    let broker = GpioBroker::new(MemoryGpioBackend::new(), apertures).expect("broker");

    assert_eq!(
        broker.direction(1).expect("output line"),
        GpioDirection::Output
    );
    assert_eq!(
        broker.direction(2).expect("input line"),
        GpioDirection::Input
    );
    assert_eq!(
        broker.direction(3).expect("bidirectional line"),
        GpioDirection::Bidirectional
    );
    assert_eq!(
        broker.direction(4),
        Err(GpioError::UnknownGuestLine { guest_line: 4 })
    );
}

#[test]
fn an_undeclared_guest_line_is_refused() {
    let aperture = aperture(17, "gpiochip0:17", GpioDirection::Bidirectional);
    let mut broker = GpioBroker::new(MemoryGpioBackend::new(), [aperture]).expect("broker");

    for guest_line in [0, 18] {
        let unknown = GpioError::UnknownGuestLine { guest_line };
        assert_eq!(broker.read(guest_line), Err(unknown.clone()));
        assert_eq!(broker.write(guest_line, true), Err(unknown.clone()));
        assert_eq!(broker.direction(guest_line), Err(unknown));
    }
}

#[test]
fn guest_lines_translate_to_their_declared_host_lines() {
    let mut backend = MemoryGpioBackend::new();
    backend
        .set("gpiochip2:7", true)
        .expect("seed a host input line");

    let apertures = [
        aperture(4, "gpiochip1:22", GpioDirection::Output),
        aperture(5, "gpiochip2:7", GpioDirection::Input),
    ];
    let mut broker = GpioBroker::new(backend, apertures).expect("broker");

    assert!(broker.read(5).expect("guest 5 reads gpiochip2:7"));
    broker.write(4, true).expect("guest 4 writes gpiochip1:22");

    assert_eq!(broker.backend().value("gpiochip1:22"), Some(true));
    assert_eq!(broker.backend().value("gpiochip2:7"), Some(true));
    assert_eq!(
        broker.backend().value("gpiochip0:4"),
        None,
        "the guest line number is not itself a host line"
    );
}

#[test]
fn a_duplicate_guest_line_is_refused_at_construction() {
    let apertures = [
        aperture(4, "gpiochip0:4", GpioDirection::Output),
        aperture(4, "gpiochip1:9", GpioDirection::Input),
    ];
    let error = GpioBroker::new(MemoryGpioBackend::new(), apertures)
        .err()
        .expect("a duplicate guest line must not be silently shadowed");

    assert_eq!(error, GpioError::DuplicateGuestLine { guest_line: 4 });
}

#[test]
fn a_policy_builds_a_broker_with_only_its_gpio_lines() {
    let policy =
        AperturePolicy::closed().with_gpio(aperture(7, "gpiochip0:7", GpioDirection::Input));
    let mut broker = GpioBroker::from_policy(MemoryGpioBackend::new(), &policy).expect("broker");

    assert_eq!(
        broker.direction(7).expect("declared line"),
        GpioDirection::Input
    );
    assert!(!broker.read(7).expect("input line reads low"));
    assert_eq!(
        broker.direction(8),
        Err(GpioError::UnknownGuestLine { guest_line: 8 })
    );
}
