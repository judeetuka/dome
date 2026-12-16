//! The smallest useful PID 1.
//!
//! A foundation's init: mount devtmpfs, the chamber's disk at `/data` when `/dev/vda` is
//! present, and the 9p share at `/work` (or the path in `/etc/dome/share`) when one was given;
//! then assume the identity recorded in `/etc/dome/user`. It runs what `/etc/dome/bootstrap`
//! names (package installation with mise), runs the optional fetch probe, and finally either
//! execs the workload (`/workload` or argv[1]) with a working console or stays alive.
//!
//! It is deliberately tiny and statically linked. The kernel's own documentation lists missing
//! library dependencies as a way init fails to start, and a static binary cannot fail that way;
//! a foundation containing this file needs no C library at all. Console handling matters here:
//! devtmpfs is mounted by init, so init opens `/dev/console` for the process it hands over to.
//!
//! # Usage
//!
//! ```text
//! dome-init [workload]
//! ```

use std::io::Write;
use std::path::Path;

/// Where a workload embedded in the image is placed by the builder.
const EMBEDDED_WORKLOAD: &str = "/workload";

fn main() {
    mount_devtmpfs();

    // Storage and the share first: they need root to mount, and they are facts about the machine
    // rather than about the user.
    mount_storage();
    mount_share(uid_of_image(), gid_of_image());

    // Who this chamber is, before anything runs as anybody.
    assume_identity();

    // Anything the image needs to install for itself happens first: the installers are shell
    // scripts, so the shell has to be part of the image for this to be possible at all.
    run_bootstrap();

    // The probe runs after the rest of the boot: the network is not configured the instant init
    // starts, and a probe that reports "try again" has tested the clock, not the stack.
    run_fetch_probe();

    // The kernel starts init with no arguments, so an embedded program is found by convention.
    let workload = std::env::args().nth(1).or_else(|| {
        Path::new(EMBEDDED_WORKLOAD)
            .is_file()
            .then(|| EMBEDDED_WORKLOAD.to_owned())
    });

    say(&format!(
        "starting as pid 1{}",
        match &workload {
            Some(path) => format!(", then handing over to {path}"),
            None => String::new(),
        }
    ));

    match workload {
        Some(path) => {
            // Replacing pid 1 rather than forking keeps the workload as the reaper, which is
            // what a single-process chamber wants.
            use std::os::unix::process::CommandExt;

            // A workload inherits the console, which init has to open for it: the kernel gives pid
            // 1 fds 0, 1 and 2 only when /dev/console exists at that moment, and devtmpfs is
            // mounted later - by this program. Without this a shell's output goes nowhere, and a
            // command that fails looks like a command that ran and said nothing.
            let mut command = std::process::Command::new(&path);
            command.arg0(&path);

            if let Ok(console) = std::fs::OpenOptions::new().write(true).open("/dev/console") {
                if let Ok(stdin) = std::fs::OpenOptions::new().read(true).open("/dev/console") {
                    command.stdin(std::process::Stdio::from(stdin));
                }

                if let Ok(out) = console.try_clone() {
                    command.stdout(std::process::Stdio::from(out));
                }

                if let Ok(err) = console.try_clone() {
                    command.stderr(std::process::Stdio::from(err));
                }
            }

            let error = command.exec();
            say(&format!("cannot execute {path}: {error}"));
            halt(127);
        }
        None => {
            say("nothing to run, staying alive");
            // Sleeping rather than exiting: the kernel panics if pid 1 exits, and a panic would
            // look like a failure when the boot actually succeeded.
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
    }
}

/// Mount devtmpfs on /dev, which is where the console device lives.
///
/// The kernel hands init a console, but only if the device node exists. A foundation carries an
/// empty /dev, so the first thing a real init does is fill it. Without this, writes go nowhere and
/// a boot looks silent even though the binary ran.
fn mount_devtmpfs() {
    let _ = std::fs::create_dir_all("/dev");

    #[allow(unsafe_code)]
    // SAFETY: the three byte strings are NUL-terminated and outlive the call, the flags are
    // zero, and the data pointer is null, which is what devtmpfs expects for a fresh mount.
    let result = unsafe {
        libc::mount(
            c"devtmpfs".as_ptr(),
            c"/dev".as_ptr(),
            c"devtmpfs".as_ptr(),
            0,
            std::ptr::null(),
        )
    };

    // Success, or it was already mounted by a previous boot stage; either way /dev is usable.
    let _ = result;

    // /tmp and /proc are commonly expected even by a minimal workload.
    let _ = std::fs::create_dir_all("/tmp");
    let _ = std::fs::create_dir_all("/proc");
    #[allow(unsafe_code)]
    // SAFETY: as above; proc takes no data pointer.
    let _ = unsafe {
        libc::mount(
            c"proc".as_ptr(),
            c"/proc".as_ptr(),
            c"proc".as_ptr(),
            0,
            std::ptr::null(),
        )
    };
}

/// Install what the image records in /etc/dome/bootstrap.
///
/// The host is not involved: the chamber fetches each manager with its own static fetcher and
/// runs the result with its own shell.
fn run_bootstrap() {
    let Ok(manifest) = std::fs::read_to_string("/etc/dome/bootstrap") else {
        return;
    };

    let mut url: Option<String> = None;
    let mut release: Option<String> = None;
    let mut packages: Vec<String> = Vec::new();

    for line in manifest.lines() {
        match line.split_once('=') {
            Some(("url", value)) => url = Some(value.to_owned()),
            Some(("release", value)) => release = Some(value.to_owned()),
            Some(("package", value)) => packages.push(value.to_owned()),
            Some(("manager", name)) => {
                say(&format!("installing {name}"));
            }
            _ => {}
        }
    }

    // A place to put what is fetched. A chamber has no distribution, so nothing creates /run for
    // it; a missing directory here reads as a failed download.
    if let Err(error) = std::fs::create_dir_all("/run") {
        say(&format!("cannot create /run: {error}"));
        return;
    }

    // A manager published as a release is installed from it: no script, no userland, and the
    // archive is verified before anything is unpacked.
    if release.is_some() {
        say("installing from the published release index");

        // A child whose log has nowhere to go will die rather than work: give it a sink that
        // works, the kernel log, and fall back to a file if even that is unavailable.
        let mut command = std::process::Command::new("/usr/bin/dome-fetch");
        command.arg("--install").arg(format!("{}/.local", home()));

        let sink = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/kmsg")
            .or_else(|_| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/manager.log")
            });

        if let Ok(sink) = sink
            && let (Ok(out), Ok(err)) = (sink.try_clone(), sink.try_clone())
        {
            command.stdout(out);
            command.stderr(err);
        }

        let status = command.status();

        // The child's own account of what happened, which is the only useful report when it fails.
        if let Ok(trace) = std::fs::read_to_string("/tmp/dome-fetch.trace") {
            let tail: Vec<&str> = trace.lines().rev().take(5).collect();
            let summary = tail.into_iter().rev().collect::<Vec<_>>().join("; ");
            let short: String = summary.chars().take(500).collect();
            say(&format!("manager: {short}"));
        }

        match status {
            Ok(status) if status.success() => {}
            Ok(status) => {
                say(&format!("installing the manager failed: {status}"));
                return;
            }
            Err(error) => {
                say(&format!("cannot install the manager: {error}"));
                return;
            }
        }

        install_packages(&packages);
        return;
    }

    let Some(url) = url else {
        say("nothing to install");
        return;
    };

    say(&format!("fetching {url}"));

    // A tty write from userspace needs the serial transmitter interrupt, and the engine does not
    // deliver one yet; /dev/kmsg does not. Until that is fixed, the fetcher and the installer speak
    // through the kernel log, which is the channel we know works.
    match std::fs::read_to_string("/etc/resolv.conf") {
        Ok(text) => say(&format!("resolv.conf contains {text:?}")),
        Err(error) => say(&format!("cannot read /etc/resolv.conf: {error}")),
    }

    let log = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/kmsg")
        .ok();
    let mut command = std::process::Command::new("/usr/bin/dome-fetch");
    command.arg(&url).arg("/run/installer");

    if let Some(log) = log.as_ref() {
        command.stdout(
            log.try_clone()
                .unwrap_or_else(|_| log.try_clone().expect("clone")),
        );
        command.stderr(
            log.try_clone()
                .unwrap_or_else(|_| log.try_clone().expect("clone")),
        );
    }

    // Run the child and stream its trace while it runs. Waiting for exit and reporting afterwards
    // means a child that hangs reports nothing at all, which is exactly when the report matters.
    match command.spawn() {
        Ok(mut child) => {
            let mut seen = 0usize;
            let mut finished = None;

            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        finished = Some(status);
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        say(&format!("cannot wait for the fetcher: {error}"));
                        break;
                    }
                }

                // Whatever the child has recorded so far, a few lines at a time.
                if let Ok(trace) = std::fs::read_to_string("/tmp/dome-fetch.trace") {
                    let lines: Vec<&str> = trace.lines().collect();
                    for line in lines.iter().skip(seen).take(4) {
                        let short: String = line.chars().take(160).collect();
                        say(&format!("fetcher: {short}"));
                    }
                    seen = lines.len();
                }

                std::thread::sleep(std::time::Duration::from_millis(400));
            }

            // The whole trace, once the child is gone: a streaming window shows the beginning of a
            // story and the ending is usually the part that matters.
            if let Ok(trace) = std::fs::read_to_string("/tmp/dome-fetch.trace") {
                let tail: Vec<&str> = trace.lines().rev().take(6).collect();
                let summary = tail.into_iter().rev().collect::<Vec<_>>().join("; ");
                let short: String = summary.chars().take(600).collect();
                say(&format!("the fetcher finished: {short}"));
            }

            match finished {
                Some(status) if status.success() => {}
                Some(status) => {
                    say(&format!("fetching the installer failed: {status}"));
                    return;
                }
                None => {
                    say("the fetcher did not finish");
                    return;
                }
            }
        }
        Err(error) => {
            say(&format!("cannot run /usr/bin/dome-fetch: {error}"));
            return;
        }
    }
    // The installer is a shell script, so it runs with the shell that is part of the image.
    //
    // Its output is captured rather than inherited: a script's own words are the only useful
    // report when it exits with a number, and the console is the one channel a chamber cannot be
    // relied on to have.
    let log = std::fs::File::create("/tmp/installer.log").ok();
    let mut command = std::process::Command::new("/bin/sh");
    command.arg("/run/installer");
    command.env("PATH", "/bin:/usr/bin");

    if let Some(log) = log.as_ref()
        && let (Ok(out), Ok(err)) = (log.try_clone(), log.try_clone())
    {
        command.stdout(out);
        command.stderr(err);
    }

    match command.status() {
        Ok(status) => {
            say(&format!("installer finished: {status}"));

            if let Ok(text) = std::fs::read_to_string("/tmp/installer.log") {
                let tail: Vec<&str> = text.lines().rev().take(8).collect();
                let summary = tail.into_iter().rev().collect::<Vec<_>>().join("; ");
                let short: String = summary.chars().take(700).collect();
                say(&format!("installer said: {short}"));
            }
        }
        Err(error) => say(&format!("cannot run /bin/sh: {error}")),
    }

    let _ = std::fs::remove_file("/etc/dome/bootstrap");
}

/// Install the packages the recipe asked for, with the manager that was just installed.
///
/// The manager runs as a chamber process like any other: it is verified before it is trusted, and
/// its own downloads go through the same network.
fn install_packages(packages: &[String]) {
    // The configuration the image carries is what mise knows how to read: backends, versions and
    // options all live there, and asking mise to read it supports what mise supports.
    if let Ok(config) = std::fs::read_to_string("/etc/dome/mise.toml") {
        say("installing the configured tools");

        let _ = std::fs::create_dir_all(home());
        if std::fs::write(format!("{}/mise.toml", home()), config).is_err() {
            say("cannot place the tool configuration");
            return;
        }

        // The manager was installed into this chamber's own prefix, which is the user's home.
        let mise = format!("{}/.local/mise/bin/mise", home());
        let mut command = std::process::Command::new(&mise);
        command
            .arg("install")
            .current_dir(home())
            .env("HOME", home())
            .env("MISE_DATA_DIR", format!("{}/.local/share/mise", home()))
            .env("MISE_CONFIG_DIR", format!("{}/.config/mise", home()))
            .env("MISE_CACHE_DIR", format!("{}/.cache/mise", home()));

        match std::fs::symlink_metadata(&mise) {
            Ok(meta) => say(&format!("manager at {mise} ({} bytes)", meta.len())),
            Err(error) => say(&format!("manager missing at {mise}: {error}")),
        }

        let sink = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/kmsg")
            .or_else(|_| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/mise.log")
            });

        if let Ok(sink) = sink
            && let (Ok(out), Ok(err)) = (sink.try_clone(), sink.try_clone())
        {
            command.stdout(out);
            command.stderr(err);
        }

        match command.status() {
            Ok(status) if status.success() => say("the configured tools are installed"),
            Ok(status) => say(&format!("installing the configured tools failed: {status}")),
            Err(error) => say(&format!("cannot run the manager: {error}")),
        }

        // A tool that is installed and not on the PATH is a path, not a command. mise's shims are
        // what turn it into one, and the chamber's PATH has to include them.
        let mut reshim = std::process::Command::new("/opt/mise/bin/mise");
        reshim
            .arg("reshim")
            .env("HOME", home())
            .env("MISE_DATA_DIR", format!("{}/.local/share/mise", home()));

        if let Ok(sink) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg")
            && let (Ok(out), Ok(err)) = (sink.try_clone(), sink.try_clone())
        {
            reshim.stdout(out);
            reshim.stderr(err);
        }

        let _ = reshim.status();

        let shims = format!("{}/.local/share/mise/shims", home());
        let path = format!("{}/.local/mise/bin:{shims}:/bin:/usr/bin", home());
        #[allow(unsafe_code)]
        // SAFETY: setting an environment variable before any thread is created is sound, and this
        // runs before the workload is executed.
        unsafe {
            std::env::set_var("PATH", &path);
        }

        // And the proof: the tool that was installed is a command now.
        if std::path::Path::new(&format!("{shims}/node")).exists() {
            // A shim resolves which version to run from the configuration above the directory it
            // runs in, so it has to run where that configuration is.
            let version = std::process::Command::new(format!("{shims}/node"))
                .arg("--version")
                .current_dir(home())
                .output();

            match version {
                Ok(output) => {
                    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    let short: String = error.chars().take(200).collect();
                    say(&format!(
                        "toolchain: node {text} ({}) {short}",
                        output.status
                    ));
                }
                Err(error) => say(&format!("cannot run the installed node: {error}")),
            }
        } else {
            say("no shims were created, so the tools are not commands yet");
        }

        return;
    }

    if packages.is_empty() {
        say("no packages requested");
        return;
    }

    let mise = "/opt/mise/bin/mise";
    if !std::path::Path::new(mise).exists() {
        say(&format!("no manager at {mise}"));
        return;
    }

    for package in packages {
        // The prefix says which manager installs it; the manager itself wants the rest.
        let spec = package
            .split_once(':')
            .map(|(_, rest)| rest)
            .unwrap_or(package);
        say(&format!("installing {spec}"));

        // The manager is a Rust program like the fetcher, and a child whose log cannot be written
        // dies rather than works. It speaks through the kernel log.
        let mut command = std::process::Command::new(mise);
        command
            .arg("install")
            .arg(spec)
            .env("HOME", home())
            .env("MISE_DATA_DIR", format!("{}/.local/share/mise", home()))
            .env("MISE_CONFIG_DIR", format!("{}/.config/mise", home()))
            .env("MISE_CACHE_DIR", format!("{}/.cache/mise", home()));

        let sink = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/kmsg")
            .or_else(|_| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/mise.log")
            });

        if let Ok(sink) = sink
            && let (Ok(out), Ok(err)) = (sink.try_clone(), sink.try_clone())
        {
            command.stdout(out);
            command.stderr(err);
        }

        let status = command.status();

        match status {
            Ok(status) if status.success() => say(&format!("installed {spec}")),
            Ok(status) => say(&format!("{spec} failed: {status}")),
            Err(error) => say(&format!("cannot run {mise}: {error}")),
        }
    }
}

/// Write a line where a boot observer will see it.
///
/// /dev/console is the kernel's own console and works before anything else is mounted; stdout
/// is a fallback for a run where the console device is absent.
/// The identity this chamber runs as, as the image recorded it.
///
/// A chamber is the host's user inside a cage: the same numeric uid and gid, the same name, and a
/// home of its own. Files then keep the owner a project expects, instead of becoming root-owned the
/// moment a workload writes them.
/// Mount the disk at /data, if the chamber was given one.
///
/// The root filesystem is an initramfs: everything in it is RAM and disappears with the chamber.
/// This is the part that does not, so it is mounted before the workload runs and owned by the user
/// that will write to it.
/// One mount(2) call, kept in one place so the unsafe block sits inside a function.
fn try_mount(
    source: &std::ffi::CString,
    target: &std::ffi::CString,
    kind: &std::ffi::CString,
    options: Option<&std::ffi::CString>,
) -> i32 {
    #[allow(unsafe_code)]
    // SAFETY: every pointer is a valid NUL-terminated string that outlives the call, and the
    // options pointer is either null or a valid C string.
    unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            0,
            options
                .map(|value| value.as_ptr().cast())
                .unwrap_or(std::ptr::null()),
        )
    }
}

/// Mount sysfs, which is where the kernel describes its devices.
fn mount_sysfs() -> bool {
    if std::path::Path::new("/sys/bus").exists() {
        return true;
    }

    let _ = std::fs::create_dir_all("/sys");

    let source = std::ffi::CString::new("sysfs").expect("static");
    let target = std::ffi::CString::new("/sys").expect("static");
    let kind = std::ffi::CString::new("sysfs").expect("static");

    #[allow(unsafe_code)]
    // SAFETY: every pointer is a valid NUL-terminated string that outlives the call.
    let mounted = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    };

    if mounted != 0 {
        return false;
    }

    std::path::Path::new("/sys/bus").exists()
}

/// The uid the image records, so a mount can be given away before the user is assumed.
fn uid_of_image() -> u32 {
    ids().0
}

fn gid_of_image() -> u32 {
    ids().1
}

fn ids() -> (u32, u32) {
    std::fs::read_to_string("/etc/dome/user")
        .ok()
        .and_then(|text| {
            let mut parts = text.trim().split(':');
            let _name = parts.next()?;
            let uid = parts.next()?.parse::<u32>().ok()?;
            let gid = parts.next()?.parse::<u32>().ok()?;
            Some((uid, gid))
        })
        .unwrap_or((0, 0))
}

fn mount_storage() {
    // The disk belongs to the chamber's user once it is mounted, and that identity is the one the
    // image records.
    let (uid, gid) = ids();

    // A kernel without the block device, or a chamber started with no disk, both look like this:
    // no /dev/vda. That is not an error, it is a chamber without storage.
    if !Path::new("/dev/vda").exists() {
        return;
    }

    let _ = std::fs::create_dir_all("/data");

    let source = std::ffi::CString::new("/dev/vda").expect("static");
    let target = std::ffi::CString::new("/data").expect("static");
    let kind = std::ffi::CString::new("ext4").expect("static");

    #[allow(unsafe_code)]
    // SAFETY: every pointer is a valid NUL-terminated string that outlives the call, and the
    // optional arguments pointer is null, which the syscall accepts.
    let mounted = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    };

    if mounted != 0 {
        let error = std::io::Error::last_os_error();
        say(&format!("cannot mount /dev/vda at /data: {error}"));
        return;
    }

    // The disk belongs to the user the chamber runs as, or every write to it is a permission error.
    if let Ok(path) = std::ffi::CString::new("/data") {
        #[allow(unsafe_code)]
        // SAFETY: as above: a valid NUL-terminated path, and ids that came from the image.
        unsafe {
            libc::chown(path.as_ptr(), uid, gid);
        }
    }

    say("storage: /dev/vda is mounted at /data");

    // Asked for by the kernel command line, because a probe that always runs is a file nobody asked
    // for on a disk that is meant to be the chamber's.
    if std::fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .contains("dome.storage_probe")
    {
        let marker = "/data/probe.txt";
        let body = "written by the chamber, read by the host\n";

        match std::fs::write(marker, body) {
            Ok(()) => say(&format!("storage: wrote {} bytes to {marker}", body.len())),
            Err(error) => say(&format!("storage: cannot write {marker}: {error}")),
        }
    }
}

/// Fetch one URL, when the kernel command line names one.
///
/// The smallest complete proof of the network stack: a name resolved, a connection made through the
/// user-mode network, a TLS exchange, and bytes that came from somewhere real.
fn run_fetch_probe() {
    let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let Some(word) = cmdline
        .split_whitespace()
        .find(|word| word.starts_with("dome.fetch_probe="))
    else {
        return;
    };

    let url = word
        .strip_prefix("dome.fetch_probe=")
        .unwrap_or_default()
        .to_owned();

    say(&format!("fetch probe: {url}"));

    // The kernel configures the interface from its own work queue, so a fetch started the instant
    // init runs resolves nothing and reports "try again". A few attempts turn that into a wait.
    let mut succeeded = false;

    for attempt in 0..25 {
        let _ = std::fs::remove_file("/tmp/dome-fetch.trace");

        let mut command = std::process::Command::new("/usr/bin/dome-fetch");
        command.arg("--get").arg(&url);

        // A child that inherits a console with nobody reading it aborts instead of writing: rust's
        // error reporting treats a failed write as fatal. The kernel log always has a reader.
        if let Ok(sink) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg")
            && let (Ok(out), Ok(err)) = (sink.try_clone(), sink.try_clone())
        {
            command.stdout(out);
            command.stderr(err);
        }

        let status = command.status();

        if let Ok(trace) = std::fs::read_to_string("/tmp/dome-fetch.trace") {
            for line in trace.lines() {
                say(&format!("fetch probe: {line}"));
            }
        }

        match status {
            Ok(result) if result.success() => {
                succeeded = true;
                break;
            }
            Ok(result) => {
                if attempt == 0 {
                    say(&format!("fetch probe: not ready yet ({result})"));
                }
            }
            Err(error) => {
                say(&format!("fetch probe: cannot run the fetcher: {error}"));
                return;
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    say(if succeeded {
        "fetch probe: succeeded"
    } else {
        "fetch probe: gave up"
    });
}

/// Mount the file share at /work, if the chamber was given one.
///
/// The mount is the only place a chamber can see the host's files, so it is a mount of one directory
/// and nothing above it: the 9P server refuses anything that would leave it, which is what makes the
/// keyhole a keyhole.
fn mount_share(uid: u32, gid: u32) {
    // The device model is how a 9p mount finds its transport, so sysfs has to be there before the
    // mount is attempted. Without it a chamber with an share looks exactly like one without.
    if !mount_sysfs() {
        return;
    }

    // The mount point is a build-time decision, so the image carries it.
    let mount = std::fs::read_to_string("/etc/dome/share")
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|_| "/work".to_owned());

    let _ = std::fs::create_dir_all(&mount);

    let source = std::ffi::CString::new("dome").expect("static");
    let target = std::ffi::CString::new(mount.clone()).expect("the mount point is text");
    let kind = std::ffi::CString::new("9p").expect("static");
    let options = std::ffi::CString::new("trans=virtio,version=9p2000.L").expect("static");

    // A chamber with no share must not wait for one: the driver's directory says whether a 9p
    // device exists at all, and only a device that is still probing is worth waiting for.
    let has_device = std::fs::read_dir("/sys/bus/virtio/drivers/9pnet_virtio")
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("virtio"))
        })
        .unwrap_or(false);

    if !has_device {
        return;
    }

    // The device may still be probing when the init runs, and a mount that arrives too early says
    // "no channels available" - which reads like a broken share rather than a race. So it waits,
    // briefly: a device that is bound is already there.
    let mut mounted = -1;

    for attempt in 0..10 {
        mounted = try_mount(&source, &target, &kind, Some(&options));

        if mounted == 0 {
            break;
        }

        if attempt == 0 {
            say("share: waiting for the device to probe");
        }

        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    if mounted != 0 {
        // A chamber with no share looks like this too, so the reason is reported rather than
        // swallowed: a mount that fails for a reason nobody can see costs a debugging session.
        let error = std::io::Error::last_os_error();

        // What the kernel thinks it has, because "no channels available" says nothing about why.
        for path in [
            "/sys/bus/virtio/devices",
            "/sys/bus/virtio/drivers/9pnet_virtio",
        ] {
            if let Ok(entries) = std::fs::read_dir(path) {
                let names: Vec<String> = entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect();
                say(&format!("share: {path} -> {}", names.join(",")));
            } else {
                say(&format!("share: {path} is not there"));
            }
        }

        if std::path::Path::new("/sys/bus/virtio/devices")
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false)
        {
            say(&format!("share: cannot mount /work: {error}"));
        }

        return;
    }

    if let Ok(path) = std::ffi::CString::new(mount.clone()) {
        #[allow(unsafe_code)]
        // SAFETY: a valid NUL-terminated path and ids read from the image.
        unsafe {
            libc::chown(path.as_ptr(), uid, gid);
        }
    }

    say(&format!("share: the host directory is mounted at {mount}"));

    // Asked for by the kernel command line, like the storage probe: a chamber should not leave files
    // in a host directory unless it was asked to.
    if std::fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .contains("dome.share_probe")
    {
        match std::fs::read_to_string("/work/from-the-host.txt") {
            Ok(text) => say(&format!("share: read {:?} through the mount", text.trim())),
            Err(error) => say(&format!("share: cannot read through the mount: {error}")),
        }

        let body = "written by the chamber, through the share";
        match std::fs::write("/work/from-the-chamber.txt", body) {
            Ok(()) => say(&format!("share: wrote {} bytes back", body.len())),
            Err(error) => say(&format!("share: cannot write through the mount: {error}")),
        }
    }
}

/// Where this chamber keeps its files: the user's home, which is the identity it runs as.
fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/root".to_owned())
}

fn assume_identity() {
    let Ok(text) = std::fs::read_to_string("/etc/dome/user") else {
        // An image that records no identity runs as root, which is what a build-only image wants -
        // but silence here once hid a file that was in the archive and not in the boot.
        say("no identity is recorded, so this chamber runs as root");
        return;
    };

    let mut parts = text.trim().split(':');
    let (Some(name), Some(uid), Some(gid), Some(home)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        say("the recorded identity is not readable");
        return;
    };

    let (Ok(uid), Ok(gid)) = (uid.parse::<u32>(), gid.parse::<u32>()) else {
        say("the recorded identity has no numeric ids");
        return;
    };

    // The home and the place packages go have to belong to this user before it is this user.
    for directory in [
        home.to_owned(),
        format!("{home}/.local"),
        format!("{home}/.cache"),
        format!("{home}/.config"),
    ] {
        let _ = std::fs::create_dir_all(&directory);

        let Ok(path) = std::ffi::CString::new(directory.clone()) else {
            continue;
        };

        #[allow(unsafe_code)]
        // SAFETY: the path is a valid NUL-terminated string for the duration of the call.
        unsafe {
            libc::chown(path.as_ptr(), uid, gid);
        }
    }

    #[allow(unsafe_code)]
    // SAFETY: setting the environment before any other thread exists is sound, and this runs
    // before the workload is started.
    unsafe {
        std::env::set_var("HOME", home);
        std::env::set_var(
            "PATH",
            format!("{home}/.local/bin:{home}/.local/share/mise/shims:/bin:/usr/bin"),
        );
        std::env::set_var("USER", name);
        std::env::set_var("LOGNAME", name);

        if std::path::Path::new("/etc/ssl/certs/ca-certificates.crt").is_file() {
            std::env::set_var("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt");
        }
    }

    // The devices and directories a user is entitled to: the console and the kernel log they cannot
    // open themselves, and a temporary directory that is actually writable. A normal boot does this,
    // and skipping it gives a chamber that can run but cannot say anything.
    for device in [
        "/dev/console",
        "/dev/kmsg",
        "/dev/ttyS0",
        "/dev/null",
        "/dev/zero",
    ] {
        if let Ok(path) = std::ffi::CString::new(device) {
            #[allow(unsafe_code)]
            // SAFETY: the path is a valid NUL-terminated string for the duration of the call.
            unsafe {
                libc::chown(path.as_ptr(), uid, gid);
            }
        }
    }

    if let Ok(path) = std::ffi::CString::new("/tmp") {
        #[allow(unsafe_code)]
        // SAFETY: the path is a valid NUL-terminated string for the duration of the call.
        unsafe {
            libc::chown(path.as_ptr(), uid, gid);
            libc::chmod(path.as_ptr(), 0o1777);
        }
    }

    say(&format!("running as {name} ({uid}:{gid}) in {home}"));

    #[allow(unsafe_code)]
    // SAFETY: setgid then setuid, in that order, before exec; both are the process's own ids and
    // neither can fail in a way that leaves a stale credential in use, because the caller is root.
    unsafe {
        if libc::setgid(gid) != 0 || libc::setuid(uid) != 0 {
            say("cannot become the recorded identity; staying root");
        }
    }
}
fn say(message: &str) {
    // One-time diagnosis of the console device: if opening it fails, everything a workload prints
    // disappears without an error anywhere.
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let state = match std::fs::OpenOptions::new().write(true).open("/dev/console") {
            Ok(_) => "console-open-ok".to_owned(),
            Err(error) => format!("console-open-failed: {error}"),
        };

        if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
            let _ = kmsg.write_all(format!("dome-init: {state}\n").as_bytes());
        }

        let listing = std::fs::read_dir("/dev")
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_else(|error| format!("unreadable: {error}"));

        if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
            let _ = kmsg.write_all(format!("dome-init: /dev contains {listing}\n").as_bytes());
        }
    });

    let line = format!("{message}\n");

    if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("/dev/console") {
        let _ = console.write_all(line.as_bytes());
        let _ = console.flush();
    }

    let _ = std::io::stdout().write_all(line.as_bytes());
    let _ = std::io::stdout().flush();

    // Also leave a trace on the kernel ring buffer, which survives even when the console does not.
    if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = kmsg.write_all(format!("dome-init: {message}\n").as_bytes());
    }
}

fn halt(code: i32) -> ! {
    #[allow(unsafe_code)]
    // SAFETY: reboot with RB_POWER_OFF takes no pointers and does not touch memory.
    unsafe {
        libc::reboot(libc::RB_POWER_OFF);
    }
    std::process::exit(code)
}
