//! Bringing the pieces together: memory, kernel, zero page, vCPU, cage.
//!
//! The ordering here is not stylistic. It is forced by two measured facts from T20:
//! `unshare(CLONE_NEWUSER)` fails with EINVAL in a multithreaded process, and seccomp
//! filters are only inherited by threads created after they are installed. So everything
//! is prepared while single-threaded, the cage goes on, and only then may threads start.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dome_core::MemorySize;

use crate::EngineError;
use crate::boot::{PlacedInitrd, write_zero_page};
use crate::devices::ChamberIo;
use crate::linux::LinuxEngine;
use crate::loader::{MIN_KERNEL_ADDRESS, load_bzimage};
use crate::memory::GuestMemory;
use crate::sandbox;
use crate::vcpu::{Vcpu, VcpuEntry, VcpuSnapshot, VcpuStop, map_guest_memory};

/// Upper bound on device exits before a launch is abandoned.
///
/// Booting a kernel to a shell costs tens of thousands of single-byte serial exits, so this
/// is generous; it exists so a guest that spins on a device cannot hang the process.
const MAX_EXITS: u64 = 5_000_000;

/// What to boot.
#[derive(Debug, Clone)]
pub struct LaunchRequest {
    /// Path to a bzImage.
    pub kernel: PathBuf,
    /// Guest RAM.
    pub memory: MemorySize,
    /// Optional initramfs image.
    pub initramfs: Option<PathBuf>,
    /// Optional disk image: the storage a chamber writes to, and the only thing that survives it.
    pub disk: Option<PathBuf>,
    /// Optional directory shown inside the chamber: a share of the host.
    pub share: Option<PathBuf>,
    /// Whether the share refuses writes from the chamber.
    pub share_read_only: bool,
    /// Optional key for a sealed disk. Without it, a sealed image is not opened at all.
    pub disk_key: Option<PathBuf>,
    /// This chamber's measurement: what a sealed disk is bound to. Only the caller knows what it is
    /// launching, so only the caller can say.
    pub disk_measurement: Option<[u8; 32]>,
    /// Kernel command line.
    pub cmdline: String,
    /// Apply the process cage before running the guest.
    ///
    /// DEFAULT OFF, and that is a safety property rather than caution: entering a user
    /// namespace moves the *calling process* into it permanently. A library must not
    /// silently re-namespace its caller. Only a dedicated, disposable child process should
    /// set this.
    pub cage: bool,
    /// Wall-clock limit for the whole boot.
    pub timeout: Duration,
    /// Capture guest memory and CPU state when the run ends, for a seal.
    ///
    /// This is a **post-mortem** capture: the snapshot is taken after the run loop stops, so
    /// the CPU reflects the terminal state. A guest that halted cleanly is paused; one that
    /// triple-faulted is in its reset state, where CR0.PE is clear. Freezing a live guest
    /// mid-flight needs the sentinel (T33), and this flag does not pretend otherwise.
    pub capture_state: bool,
    /// Trap on denied syscalls instead of killing, so the number is reported.
    pub diagnose_cage: bool,
}

impl LaunchRequest {
    /// A minimal request for the given kernel and memory.
    pub fn new(kernel: impl Into<PathBuf>, memory: MemorySize) -> Self {
        Self {
            kernel: kernel.into(),
            memory,
            initramfs: None,
            disk: None,
            share: None,
            share_read_only: false,
            disk_key: None,
            disk_measurement: None,
            cmdline: "console=ttyS0 earlyprintk=ttyS0 panic=1".to_owned(),
            cage: false,
            timeout: Duration::from_secs(60),
            diagnose_cage: false,
            capture_state: false,
        }
    }

    /// Attach an initramfs.
    pub fn with_initramfs(mut self, path: impl Into<PathBuf>) -> Self {
        self.initramfs = Some(path.into());
        self
    }

    /// Replace the command line.
    pub fn with_cmdline(mut self, cmdline: impl Into<String>) -> Self {
        self.cmdline = cmdline.into();
        self
    }

    /// Enable the cage. Only for a disposable child process.
    pub fn with_cage(mut self) -> Self {
        self.cage = true;
        self
    }
}

/// Guest state captured at the end of a run.
#[derive(Debug, Clone)]
pub struct CapturedState {
    /// The whole of guest RAM, as a seal would store it.
    pub memory: Vec<u8>,
    /// The vCPU's architectural state.
    pub registers: VcpuSnapshot,
}

/// How a launch ended.
#[derive(Debug, Clone)]
pub struct BootOutcome {
    /// Everything the guest wrote to the serial port.
    pub console: String,
    /// Device exits serviced.
    pub exits: u64,
    /// The guest halted or shut down on its own.
    pub stopped: bool,
    /// The wall-clock limit expired first.
    pub timed_out: bool,
    /// Captured state, present only when the request asked for it.
    pub captured: Option<CapturedState>,
}

/// What the vCPU did during a run.
///
/// A guest that hangs and a guest that is asleep look identical from the outside; the difference
/// is whether the vCPU keeps coming back to the engine, and this is how that is told apart.
#[derive(Debug, Default, Clone, Copy)]
pub struct ExitCounts {
    /// Times the guest executed HLT.
    pub halted: u64,
    /// Times the guest tried to shut down.
    pub shutdown: u64,
    /// Everything else: device access and MMIO.
    pub continue_count: u64,
    /// Times a device delivered input the guest had not asked for.
    pub pushed: u64,
}

/// The interrupt number virtio devices are announced with.
///
/// A GSI, not an ISA IRQ: the guest's driver registers a handler for whatever number it is told,
/// and KVM injects on the same number through an irqfd.
pub const VIRTIO_GSI: u32 = 5;

/// Attach the disk a request names, if any.
///
/// Done here rather than in the caller because a disk is part of what a chamber is, not a detail of
/// how one boot was started: a request that names one and a boot that ignores it is the kind of
/// disagreement that looks like a broken image.
fn attach_disk(request: &LaunchRequest, io: &mut ChamberIo) -> Result<(), EngineError> {
    if let Some(image) = &request.disk {
        // A sealed disk without its key is refused rather than attached: the alternative is a device
        // that answers every read with garbage, which looks like a corrupt file system.
        if request.disk_key.is_none() && crate::disk_crypto::is_sealed(image) {
            return Err(EngineError::Setup(format!(
                "{} is sealed and no key was given",
                image.display()
            )));
        }

        io.attach_disk_maybe_sealed(image, request.disk_key.as_deref(), request.disk_measurement)
            .map_err(|error| EngineError::Setup(error.to_string()))?;
    }

    if let Some(directory) = &request.share {
        io.attach_aperture(directory, request.share_read_only)
            .map_err(|error| EngineError::Setup(error.to_string()))?;
    }

    Ok(())
}

/// Append the kernel parameters that make virtio-mmio windows discoverable.
fn announce_devices(cmdline: &str, io: &ChamberIo) -> String {
    let mut effective = cmdline.to_owned();

    // One parameter per window. The kernel's parser consumes the list, so a second device is a
    // second parameter rather than a reason to stop announcing.
    for (base, size) in io.virtio_windows() {
        let parameter = format!("virtio_mmio.device={size}@{base:#x}:{VIRTIO_GSI}");

        if !effective.contains(&parameter) {
            effective.push(' ');
            effective.push_str(&parameter);
        }
    }

    effective
}

/// A level-triggered interrupt line backed by an irqfd.
///
/// Level-triggered means the guest is not told twice until it has acknowledged the first one, and
/// KVM reports that acknowledgement by signalling the resample eventfd. Raising without waiting is
/// how a device ends up in an interrupt storm.
struct InterruptLine {
    assert: vmm_sys_util::eventfd::EventFd,
    resample: vmm_sys_util::eventfd::EventFd,
    ready: bool,
}

impl InterruptLine {
    fn register(vm: &kvm_ioctls::VmFd) -> Result<Self, EngineError> {
        let assert = vmm_sys_util::eventfd::EventFd::new(0)
            .map_err(|error| EngineError::Setup(format!("cannot create eventfd: {error}")))?;
        // Non-blocking: the line asks "has the guest acknowledged" every exit, and a blocking
        // read there would stop the chamber dead the first time it had nothing to say.
        let resample = vmm_sys_util::eventfd::EventFd::new(libc::EFD_NONBLOCK)
            .map_err(|error| EngineError::Setup(format!("cannot create eventfd: {error}")))?;

        vm.register_irqfd_with_resample(&assert, &resample, VIRTIO_GSI)
            .map_err(|error| EngineError::Setup(format!("cannot register the irqfd: {error}")))?;

        Ok(Self {
            assert,
            resample,
            ready: true,
        })
    }

    /// Raise the line if the device is asking and the guest has acknowledged the last one.
    fn service(&mut self, pending: bool) {
        if self.resample.read().is_ok() {
            self.ready = true;
        }

        if pending && self.ready {
            // If the write fails the guest will not hear about this one; the next one is still
            // attempted, because a dropped interrupt is not a reason to stop serving.
            if self.assert.write(1).is_ok() {
                self.ready = false;
            }
        }
    }
}

impl LinuxEngine {
    /// Boot a kernel in a fresh VM and return what it printed.
    ///
    /// This is a synchronous path with a wall-clock limit, not a chamber lifecycle: it
    /// exists so the pieces can be proven to work together before M4 adds scheduling.
    pub fn launch(&self, request: &LaunchRequest) -> Result<BootOutcome, EngineError> {
        // Storage is attached inside launch_with, so a request that names a disk gets exactly one.
        self.launch_with(request, ChamberIo::with_console())
    }

    /// Boot a kernel with a device set the caller chose.
    ///
    /// The device set is a parameter rather than a field on the request because a device holds
    /// state the engine does not own: a network backend outlives one boot and a test needs to
    /// inspect it afterwards.
    pub fn launch_with(
        &self,
        request: &LaunchRequest,
        mut io: ChamberIo,
    ) -> Result<BootOutcome, EngineError> {
        attach_disk(request, &mut io)?;

        let vm = self
            .kvm()
            .create_vm()
            .map_err(|error| EngineError::Setup(format!("cannot create VM: {error}")))?;

        // Without an in-kernel irqchip the guest never receives a timer interrupt and
        // appears to hang with no output at all (spike finding).
        vm.create_irq_chip()
            .map_err(|error| EngineError::Setup(format!("cannot create irqchip: {error}")))?;

        let memory = GuestMemory::allocate(request.memory)?;
        map_guest_memory(&vm, &memory)?;

        let loaded = load_bzimage(&memory, &request.kernel, MIN_KERNEL_ADDRESS)?;
        let header = loaded
            .setup_header
            .ok_or_else(|| EngineError::Setup("kernel image carries no setup header".to_owned()))?;

        let initrd = match &request.initramfs {
            Some(path) => {
                let bytes = std::fs::read(path).map_err(|error| {
                    EngineError::Setup(format!("cannot read initramfs {}: {error}", path.display()))
                })?;

                if bytes.is_empty() {
                    return Err(EngineError::Setup(format!(
                        "initramfs {} is empty",
                        path.display()
                    )));
                }

                // Placement depends on the chamber's size: a fixed high address would put the
                // archive outside guest RAM in any chamber smaller than that address.
                let address = crate::boot::initrd_address(memory.size_bytes(), bytes.len())?;
                memory.write(address, &bytes)?;

                Some(PlacedInitrd {
                    address,
                    size: bytes.len(),
                })
            }
            None => None,
        };

        // Linux on x86 has no device tree, so a virtio-mmio window has to be named by the kernel
        // command line. Without this the device exists and is never probed, which is a silent
        // failure: boot succeeds and the guest simply has no network.
        let cmdline = announce_devices(&request.cmdline, &io);

        let zero_page = write_zero_page(&memory, header, &cmdline, initrd, MIN_KERNEL_ADDRESS)?;

        let mut vcpu = Vcpu::create(
            self.kvm(),
            &vm,
            0,
            VcpuEntry {
                entry: loaded.entry.0,
                boot_params: zero_page.0,
            },
        )?;

        // A device that has something to say needs a way to say it. One eventfd is the line, the
        // other is the resample KVM signals when the guest acknowledges, which is what lets a
        // level-triggered line be raised again afterwards.
        let mut interrupt_line = None;
        if !io.virtio_windows().is_empty() {
            interrupt_line = Some(InterruptLine::register(&vm)?);
        }

        // The cage goes on after everything is prepared and before anything runs, so the
        // guest executes inside it rather than having it applied retroactively.
        if request.cage {
            // Order is fixed by sandbox and is not renegotiable here. The diagnostic variant
            // differs only in trapping instead of killing, so a missing allowlist entry can
            // report its own number.
            if request.diagnose_cage {
                sandbox::apply_engine_cage_diagnostic(Some(&request.kernel))?;
            } else {
                sandbox::apply_engine_cage(Some(&request.kernel))?;
            }
        }

        // The watch dog is started AFTER the cage: creating a thread before entering a user
        // namespace would make it impossible (EINVAL), so ordering is not negotiable here.
        install_alarm_handler()?;

        let finished = Arc::new(AtomicBool::new(false));
        let watchdog = start_watchdog(current_thread_id(), Arc::clone(&finished), request.timeout);

        // A heartbeat on the device line, so the engine is never asleep while a guest waits.
        //
        // Once the guest halts, KVM_RUN does not return until something interrupts it. A reply from
        // the network lives in this process, so a halted guest waiting for one would wait forever:
        // the loop that would deliver it never runs again. Measured at 4 KiB/s before this existed,
        // because progress could only happen on the guest's own timer ticks.
        if let Some(line) = interrupt_line.as_ref()
            && let Ok(kick) = line.assert.try_clone()
        {
            let running = Arc::clone(&finished);

            std::thread::spawn(move || {
                while !running.load(Ordering::Relaxed) {
                    // A spurious interrupt costs a few instructions in the guest; a missed one
                    // costs a stalled chamber.
                    if kick.write(1).is_err() {
                        break;
                    }

                    // Short enough that a reply does not wait for the guest's clock, long enough
                    // that the engine is not a busy loop while nothing is happening.
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
            });
        }

        // One object for both paths: a legacy port write and a memory-mapped write reach the
        // same devices, so the console cannot disagree with itself.
        let mut exits = 0u64;
        let mut stopped = false;
        let mut timed_out = false;

        // Exit accounting: a guest that hangs and a guest that is asleep look identical from the
        // outside, and the difference is whether the vCPU keeps returning to us.
        let mut counts = ExitCounts::default();
        let mut unhandled: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
        let mut guest_time = std::time::Duration::ZERO;
        let mut engine_time = std::time::Duration::ZERO;

        while exits < MAX_EXITS {
            let before = std::time::Instant::now();
            let stop = vcpu.run_once(&mut io);
            guest_time += before.elapsed();
            let engine_start = std::time::Instant::now();

            match stop {
                Ok(VcpuStop::Shutdown) => {
                    counts.shutdown += 1;
                    stopped = true;
                    break;
                }
                Ok(VcpuStop::Halted) => {
                    counts.halted += 1;

                    // A halted guest is waiting for something, and the network may be it.
                    if io.poll(&memory) {
                        counts.pushed += 1;
                    }
                    if let Some(line) = interrupt_line.as_mut() {
                        line.service(io.interrupt_pending());
                    }
                    // HLT is the guest saying "nothing to do until something happens", not "I am
                    // finished". Treating it as the end of the run truncated every boot the moment
                    // a process blocked on input - which looked like a silent userspace.
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    io.service_pending(&memory);

                    if let Some(line) = interrupt_line.as_mut() {
                        line.service(io.interrupt_pending());
                    }
                }
                Ok(VcpuStop::Unhandled(code)) => {
                    *unhandled.entry(code).or_insert(0) += 1;
                }
                Ok(VcpuStop::Continue) => {
                    counts.continue_count += 1;

                    // A reply can arrive between two of the guest's own accesses, so the devices
                    // are offered the chance to deliver one on every pass, not only on a doorbell.
                    if io.poll(&memory) {
                        counts.pushed += 1;
                    }
                    // A write may have rung a doorbell; only this loop has the memory a device
                    // needs to act on it.
                    io.service_pending(&memory);

                    if let Some(line) = interrupt_line.as_mut() {
                        line.service(io.interrupt_pending());
                    }
                }
                Err(EngineError::Launch(message)) if message.contains("Interrupted") => {
                    // KVM_RUN returned EINTR: the watch dog interrupted this exact thread.
                    timed_out = true;
                    break;
                }
                Err(error) => {
                    return Err(error);
                }
            }

            engine_time += engine_start.elapsed();
            exits += 1;
        }

        if std::env::var("DOME_EXIT_STATS").is_ok() {
            eprintln!(
                "dome: time in kvm {:.1}ms, in engine {:.1}ms, over {} exits",
                guest_time.as_secs_f64() * 1000.0,
                engine_time.as_secs_f64() * 1000.0,
                exits
            );
        }

        for (code, count) in &unhandled {
            eprintln!("dome: unhandled exit {code} x{count}");
        }

        for (access, count) in io.hottest_accesses(8) {
            eprintln!("dome: access {access} x{count}");
        }

        if std::env::var("DOME_EXIT_STATS").is_ok() {
            eprintln!(
                "dome: vcpu exits: halt={} shutdown={} other={} pushed={}",
                counts.halted, counts.shutdown, counts.continue_count, counts.pushed
            );
        }

        finished.store(true, Ordering::Relaxed);
        let _ = watchdog.join();

        // Capture after the loop: the guest is quiescent here, which is the coldest point a
        // synchronous launch can offer without a sentinel to freeze it.
        let captured = if request.capture_state {
            Some(CapturedState {
                memory: memory.capture()?,
                registers: vcpu.snapshot()?,
            })
        } else {
            None
        };

        Ok(BootOutcome {
            console: io.console_text(),
            exits,
            stopped,
            timed_out,
            captured,
        })
    }
}

/// Install a no-op handler so the watch dog's signal does not terminate the process.
///
/// The handler does nothing on purpose: the point is not the signal, it is that the thread
/// blocked in KVM_RUN returns EINTR and leaves the guest.
fn install_alarm_handler() -> Result<(), EngineError> {
    // SAFETY: sigaction writes only into a local, and the handler is a plain extern "C" fn.
    #[allow(unsafe_code)]
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_alarm as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);

        if libc::sigaction(libc::SIGALRM, &action, std::ptr::null_mut()) != 0 {
            return Err(EngineError::Setup(format!(
                "cannot install alarm handler: {}",
                std::io::Error::last_os_error()
            )));
        }
    }

    Ok(())
}

/// No-op signal handler.
extern "C" fn on_alarm(_signal: libc::c_int) {}

/// Identifier of the calling thread, for `pthread_kill`.
///
/// Must be `pthread_self()`: a `std::thread::Thread` is a pointer to an Arc, not a pthread
/// identifier, and reading it as one yields a value that `pthread_kill` rejects.
fn current_thread_id() -> libc::pthread_t {
    // SAFETY: pthread_self takes no arguments and always succeeds.
    #[allow(unsafe_code)]
    unsafe {
        libc::pthread_self()
    }
}

/// Interrupt `KVM_RUN` if the guest overruns its wall-clock limit.
///
/// Uses `pthread_kill` against the exact thread inside KVM_RUN rather than a signal sent to
/// the process: a process-directed signal is delivered to an arbitrary unblocked thread,
/// which is not the one blocked in the hypervisor, so the run never returns. Both the signal
/// design and KVM's `immediate_exit` were tried first and neither can reach a spinning guest
/// from a different thread.
fn start_watchdog(
    thread: libc::pthread_t,
    finished: Arc<AtomicBool>,
    limit: Duration,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let step = Duration::from_millis(50);
        let mut waited = Duration::ZERO;

        while waited < limit {
            if finished.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(step);
            waited += step;
        }

        if !finished.load(Ordering::Relaxed) {
            // SAFETY: the thread handle came from a live thread in this process.
            #[allow(unsafe_code)]
            unsafe {
                libc::pthread_kill(thread, libc::SIGALRM);
            }
        }
    })
}
