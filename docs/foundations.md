# What a foundation is

A foundation is a bootable, immutable base: a kernel, an optional initramfs, and a root
filesystem. That is the whole contract. Nothing about it requires a distribution, and nothing
requires you to accept someone else's idea of what belongs in an operating system.

## Nothing about Dome needs an OS vendor

The engine loads a bzImage and boots it. Whatever userland is inside the root filesystem is the
foundation author's business. That gives three honest options, and Dome's own recipes use the
first two:

| Approach | What you get | Rough size | Change a package by |
| --- | --- | --- | --- |
| **Assembled** (Buildroot) | exactly the kernel plus the packages you listed | ~12–20 MiB | rebuilding |
| **mise toolchains** | self-contained per-tool directories, no root and no distribution | depends on the tool | reinstalling the toolchain |
| **Your own thing** | whatever you produce, as long as it boots | anything | your call |

**No distribution base is on that list, and that is deliberate.** Alpine was in the plan as a
convenience; it is out. A base distro brings a package manager, an init, and a set of opinions
about what belongs on a system, and the point of a foundation is that it carries *only* what the
recipe names.

The assembled route is the lean one, and it is not a compromise: Buildroot compiles the kernel
and only the userland you name, statically or against musl, with no package manager on the
device. There is nothing to patch at runtime because there is nothing you did not ask for. That
is the same reasoning behind the three-device model — fewer parts is the security property.

## Shells

`busybox` provides `ash`, which is enough to run an init script and to debug a boot. `bash`,
`zsh` and `fish` are ordinary packages: Buildroot has recipes for bash and zsh, and fish is
buildable. Adding one costs its binary and libraries, nothing more. A foundation that carries
all four shells deliberately is a few megabytes, not a hundred.

## Where packages come from without a distribution

[mise](https://mise.jdx.dev) installs self-contained tool directories: a version of node, python
or rust lives under its own path and needs no root, no system package manager, and no base image.
That fits a foundation exactly, because "install a package" becomes "copy a directory".

```toml
[runtime]
packages = ["mise:node@20.11.0", "mise:python@3.12"]

[build]
packages = ["mise:rust@1.95.0"]
```

Two honest caveats:

- Most mise toolchains link against the host's C library, so shipping one means shipping that
  library too — which is what `static_linking = false` with `libc` declares. A statically linked
  binary avoids the question entirely.
- Copying a toolchain into an image is not implemented yet; today a recipe with packages is
  **refused** rather than silently producing an image without them.

## Immutability and the writable layer

The foundation on disk is never written to. A chamber mounts its own layer over it (see
`crates/dome-image/src/store.rs`), so:

- many chambers from one foundation store exactly **one** copy of it;
- a chamber that writes does not affect the foundation or any sibling;
- deleting a chamber deletes only its layer.

On a filesystem that can share extents, the layer costs almost nothing. On ext4 it is a copy,
and `dome foundation list` reports which case you are in rather than leaving you to guess.

## No base at all: kernel plus what the recipe names

A foundation does not need a distribution, a base image, or an init system. The kernel execs one
binary ([kernel documentation on init](https://docs.kernel.org/admin-guide/init.html)), and that
binary is the only thing that has to work.

The kernel's own list of ways that fails is the design brief:

1. the init binary does not exist on the root filesystem;
2. the console is unavailable, so there is nowhere to say so;
3. **the binary's library dependencies are missing** (`readelf -d` shows `NEEDED`);
4. the binary's architecture does not match;
5. it is a script whose interpreter is not itself working.

Every one of those is removed by making the workload a **static** binary: no libraries to miss,
one file to place, one architecture to match.

### What the choices cost, measured

Measured on an Arch host, because these numbers decide the design:

| Piece | Installed |
| --- | --- |
| glibc | **50.7 MiB** |
| systemd (+ libs, dbus) | **45.5 MiB** |
| bash | 9.6 MiB |
| Arch `linux` package (kernel + modules) | 151.5 MiB — **not used** |
| Dome kernel image (bzImage) | 11.7 MB |

The first row is the one that matters most. **Any dynamically linked binary drags in glibc**, so
"kernel plus your program" is only literally true when the program is static. That is why
`static_linking = true` is the default in a recipe rather than an option.

### Init is a field, not a decision made for you

| `init` | What it means |
| --- | --- |
| `none` | the kernel execs the workload directly: no init at all |
| `sentinel` | Dome's own minimal init; reaps orphans and execs the workload |
| `busybox` | BusyBox's init applet |
| `systemd`, `openrc`, `runit`, `s6`, `dinit` | a service manager, your choice |
| `path:/usr/local/sbin/foo` | any binary at that path in the image |

Worth knowing before you pick: **runit, s6, dinit, openrc, tini and dumb-init are not in the
official Arch repositories** (checked with `pacman -Si` on this host). Choosing one means the AUR
or building it, which the builder must be able to do. systemd is in every repository and costs
about 45 MiB.

### A shell, because installers are scripts

`mise.run` returns a shell script. That makes "install the package manager" circular unless the
image already has a shell, so a foundation that installs packages carries one:

```
dome shell import --profile bash --from <static bash>   # once, into a profile store
```

Measured on this host, both built from source with `musl-gcc` and no distribution:

| Shell | Size | Notes |
| --- | --- | --- |
| **bash 5.2.37** | **1.32 MB** | `--without-bash-malloc`, needs `-std=gnu89` on GCC 16 |
| busybox 1.36.1 `ash` | 2.53 MB | defconfig; brings applets a foundation should not have |

A shell is not a distribution. Bash brings its own builtins and nothing else: no @@date@@, no
@@awk@@, no @@tar@@. A vendor installer that reaches for those will fail in a foundation that
has only a shell, and the temptation is to add BusyBox for its applets. That was tried and
reverted: BusyBox is a small distribution, and a foundation that carries one has stopped being
a foundation.

The consequence is a design rule: **the chamber installs with Dome's own tooling, not with a
vendor's shell script.** Fetching is @@dome-fetch@@; unpacking and placing files is Dome's work
too. A vendor script is arbitrary code from the network, and running it to install a binary is a
larger attack surface than fetching that binary and unpacking it.

Bash is the default because the installers are written for it. Only a **static** shell is accepted:
a dynamic one would need the host's C library inside the chamber, which is the dependency that makes
an image host-specific. The image gets `/bin/bash` and `/bin/sh` as a symlink, because a shell
that is present but unnamed is a shell no script can find.

The boot order that follows:

1. `dome-init` mounts `/dev` and `/proc`
2. if `/etc/dome/bootstrap` exists, it fetches each manager with the image's own static fetcher
3. it runs that installer with `/bin/sh`
4. then it execs the workload, or stays alive

The host contributes the kernel, the init, the shell and the fetcher - all static, all resolved from
profiles. It contributes no packages, no toolchain, and no libraries.

### The kernel is Dome's, and the test fixture is not

Dome builds its own kernel. It is not a distribution kernel and it carries no modules: everything
the device set needs is compiled in, because a module is a file someone has to put somewhere and a
version someone has to match, and a foundation that depends on that is a foundation that breaks
when the kernel moves.

Until that build exists (T31), tests boot `tests/fixtures/kernel/vmlinuz-virt`, which is an
Alpine kernel. **It is a fixture, not a decision**, and it has already cost us time: its
`virtio_net` is a module, so a chamber built on it registers the network device and then has no
driver to bind. The engine is correct and the fixture cannot show it.

| What a kernel must have built in | Why |
| --- | --- |
| `virtio_mmio` | the transport, and it must be told the window on the command line |
| `virtio_net` | otherwise a chamber has a device with no driver, as the fixture does |
| `ip=` support (`CONFIG_IP_PNP`) | static addressing without a DHCP client in userspace |
| `DEVTMPFS` (+ mount at boot) | otherwise `/dev/console` does not exist and init's output is lost |
| `BINFMT_SCRIPT` | otherwise a `#!` script cannot be init or workload |

That table is the kernel profile fragment T31 has to produce, and every row came from something
that failed during M5 rather than from a specification.

### The kernel comes from a profile, not from the command line

A user names a profile; the profile resolves to an image on this host. Nobody passes a kernel
path, for the same reason nobody passes a C library:

```toml
[foundation]
kernel = "dome-minimal"     # a profile, not a file
```

```text
dome kernel import --profile dome-minimal --from <bzImage>   # once, by whoever provides it
dome build --recipe dome.toml --output foundations/dome-minimal
```

Kernel profiles live in `$XDG_DATA_HOME/dome/kernels/<profile>/vmlinuz`. Importing validates the
boot signature, so a file that is not a kernel image is refused where it is installed rather than
where it fails to boot. `--kernel` still exists on `build` as a hidden development override.

### Our own kernel, never a distribution kernel package

151.5 MiB of that table is the Arch `linux` package, and Dome does not use it. Dome builds its
own kernel image (11.7 MB) from a profile (T31) with the devices this engine actually exposes —
virtio-mmio, a 16550 UART — compiled in. There are no modules, because there is no hardware to
have modules for. That single decision is worth more than every package choice combined.

### Sections, because one list answers three questions

Compiling needs a toolchain; running does not. A recipe therefore has two stages, and the
release is assembled from the first one only:

```toml
[foundation]
name = "app"
arch = "x86_64"
kernel = "dome-minimal"   # Dome builds it; no distribution kernel involved
init = "sentinel"         # none | sentinel | busybox | systemd | openrc | runit | s6 | dinit | path:/...
static_linking = true     # the default; see below
workload = "/usr/bin/app"
package_manager = "none"  # none (default) | apk | pacman

[runtime]
packages = ["fish@3.7.1", "neovim"]      # what the release keeps; empty is valid

[build]
packages = ["rust@1.80.0", "gcc", "git"] # used to build, never shipped
artifacts = ["/build/target/release/app"]

[shell]
default = "fish"
packages = ["fish@3.7.1"]
```

Each section answers a different question: what the release keeps, what only the build needs, and
what an interactive user gets. Packages may be pinned with `name@version`.

Because the release is built from the runtime closure and the artifacts alone, the toolchain
cannot survive by accident — there is no "remove it afterwards and hope the dependencies went
with it" step. Nothing that was installed only for building is ever present to remove.

Validation is strict about the things that would be quiet mistakes: a package listed in both
stages is refused (nobody could tell which copy the image has), an artifact path must be
absolute, and an unknown init, architecture or package manager is rejected by name.

### One config file, and it can include others

A project does not repeat itself. `dome.toml` may include fragments, and the rule is the boring
one because a clever merge is a merge nobody can predict:

```toml
include = ["base.toml", "rust.toml"]

[foundation]
name = "app"          # wins over anything an include said
```

- includes are applied first, **the including file wins** for any single value;
- **lists concatenate**, include entries first, with duplicates removed;
- a cycle is refused rather than followed, and a missing include names the file it wanted.

### Any package may name its own manager

Without a prefix, the recipe's builder decides. With one, the package says which tool fetches it:

```toml
[runtime]
packages = ["fish", "pacman:docker", "yay:visual-studio-code-bin", "pacman:git@2.45.2"]
```

The prefix survives into the plan, so a report shows exactly what would be fetched and with what.

### Static linking is the default, and turning it off is bookkept

Static linking is not a style preference here. Any dynamically linked binary needs a **C library
and the dynamic loader**, which is why glibc shows up as 50.7 MiB in the table above. The kernel's
own documentation lists missing library dependencies as a way boot fails, and a static binary
cannot fail that way.

Setting `static_linking = false` is supported, and the engine does the arithmetic rather than
leaving it to memory: **the C library is added to the release closure automatically**, glibc by
default or `libc = "musl"`. The plan says so out loud.

What you give up by turning it off: a smaller total image (many binaries share one libc), and
things that need a dynamic loader at runtime — `dlopen` for plugins, NSS for user and DNS
lookups through `libnss_*`, and language runtimes that load native extensions. Those are real
needs; they are just not the default, because most workloads do not have them.

### Who the chamber runs as, and where the project lives

```toml
[user]
mode = "host"         # none (default) | host | custom
# name = "dev"
# uid  = 1000
# gid  = 1000
# home = "/home/dev"

[workspace]
path = "/home/dev/project"     # inside the image
host = "/srv/project"          # optional mapping; an aperture, so its rules apply
```

`mode = "host"` copies the host's identity — name, uid, gid — into the chamber. That is what
keeps a mapped project directory owned by you instead of by root, and it is also how Windows and
macOS behave the same way: neither has a meaningful uid, so the engine maps the host identity to
a numeric uid inside the image. `custom` is there for a fixed uid that must match other systems.

### The package manager is opt-in, and usually absent

By default the release has **no package manager**. The builder fetches the named packages on the
host and writes them into the root filesystem, which means the image contains nothing that can
install anything — a much smaller surface than an image carrying apk or pacman.

`package_manager = "apk"` or `"pacman"` puts one in, for images that genuinely should install at
runtime. That is a choice with a cost and it is recorded as one: the plan says the image can
install packages, rather than leaving it to be discovered.

### What an empty recipe means

```toml
[foundation]
name = "app"
init = "sentinel"
```

That is a complete, valid foundation: Dome's kernel, the sentinel init, static linking, no
packages, no build stage, no package manager. Roughly 12 MB, and it boots. Anything more is
something you asked for.

The recipe is validated (`crates/dome-config/src/foundation_recipe.rs`, twenty-one tests) and
`plan()` states what the choices cost: it adds the init system's own dependencies to the closure,
and reports the measured price of a service manager or of dynamic linking rather than leaving it
to be discovered.

## The base foundation: clean sheet, then install

The smallest useful foundation is **a kernel plus the least userland that can install more**.
Nothing else. No editors, no compilers, no package bloat shipped "just in case" — because every
preinstalled package is a package you did not ask for and will one day have to patch.

Two bases, because they trade differently:

| Base | Package manager | Universe | Character |
| --- | --- | --- | --- |
| `base-musl` | `apk` | Alpine | leanest; nothing you did not name |
| `base-arch` | `pacman` (and `yay` for the AUR) | Arch + AUR | widest universe, heaviest base |

### What the pieces actually cost

Measured on this Arch host, not estimated:

| Piece | Installed size |
| --- | --- |
| `bash` | 9.6 MiB |
| `pacman` + keyring + mirrorlist | ~7 MiB |
| `gcc` | 220.9 MiB |
| Arch `linux` package (kernel **and modules**) | 151.5 MiB |
| Dome's own kernel image (bzImage) | 11.7 MB |

Two conclusions, one of them against intuition:

1. **A bare Arch base is not lean.** Its kernel package alone is 151.5 MiB installed, thirteen
   times our 11.7 MB image, because Arch ships modules for every piece of hardware. Arch earns
   its place through the package universe, not through size.
2. **"Compilers out of the box" and "no bloat" cannot both be true.** `gcc` alone is 220.9 MiB.
   A base that ships a toolchain is an image most chambers will never need.

### The workflow this buys

Install once, commit, reuse — and the committed set becomes a shared, digest-addressed foundation:

```text
dome foundation commit --from base.img --name base        # import a base
dome run app.cell.toml                                    # chamber starts from "base"
  # inside: pacman -S --needed fish rust neovim
dome foundation commit --from <chamber layer> --name dev  # commit what was installed
dome run other.cell.toml                                  # starts from "dev", pays nothing again
```

The last step is the important one. Because foundations are content-addressed (T64), two people
who installed the same set converge on the same digest and the bytes are stored once. The user
starts from a clean sheet, adds only what they need, and the result is shareable rather than
private to one machine.

### Caveats worth stating

- A chamber that installs packages needs **network access** (a declared perimeter) and room in
  its writable layer.
- `commit` stores the layer **unfiltered**. A package cache, a downloaded source tarball or a
  private key in that layer travels into every chamber started from the result. Cleaning the
  layer first is the caller's job, and the store does not pretend to know what is sensitive.
- A committed foundation is immutable. Changing it means committing again, which produces a new
  digest — that is the reproducibility benefit, and also the reason a base should not carry
  anything you would have to patch weekly.

## Stacks: several chambers that belong together

A `.stack.toml` names services, each backed by a cell, and the order they start in:

```toml
[stack]
name = "app"

[services.web]
cell = "web.cell.toml"

[services.api]
cell = "api.cell.toml"
depends_on = ["web"]
```

A dependency says what it is waiting **for**, because Docker's `depends_on` only waits for the
process to start — the classic race where the database is running long before it accepts
connections:

```toml
[services.api]
cell = "api.cell.toml"
depends_on = ["db:healthy", "cache:port:6379"]   # or just "web" for started
```

| Form | Waits until |
| --- | --- |
| `"web"` | the chamber's process is running (Docker's semantics) |
| `"db:healthy"` | the chamber's health check reports healthy (T25's tracker) |
| `"cache:port:6379"` | something accepts a connection on that port inside the chamber |

Dependencies decide the start order, and a cycle is refused at parse time rather than showing up
later as chambers waiting on each other. Service names are hostnames on the stack's own network.

**The trust boundary is membership.** Chambers in a stack can reach each other, and nothing
outside the stack can reach them unless a cell publishes a port through its perimeter. That means
a stack is a group of chambers that already trust each other — the same reasoning as the shared
filesystem in ADR 0005, and the same warning applies: two services in one stack are one failure
domain in the network sense.

## What a foundation is not

- It is not a container image. A container image borrows the host kernel; a foundation carries
  its own, which is why it is larger and why it can be confidential.
- It is not a distribution. Alpine is one recipe, chosen for developer ergonomics, not a
  dependency of the design.
- It is not mutable at runtime. Changes belong in a rebuild or in the chamber's layer.

## The userland

A shell is not an operating system. Arch's own definition of the irreducible set is its @@base@@
metapackage, 28 dependencies: bash, coreutils, findutils, gawk, grep, gzip, sed, tar, xz, bzip2,
procps-ng, psmisc, util-linux, iproute2, iputils, file, shadow, pacman with its keyring, plus
glibc and gcc-libs. That is the contract an installation script or a package manager can assume.

Dome carries the same contract, but prefers a memory-safe implementation wherever a mature one
exists, because the userland is code that runs on untrusted input all day.

| Arch base piece | Dome's answer | State |
| --- | --- | --- |
| bash | static bash profile | present |
| coreutils | uutils coreutils 0.13 (Rust, MIT, one multi-call binary) | present |
| @@chmod@@, @@chown@@, @@env@@, @@id@@, @@whoami@@, @@sync@@ | @@dome-userland@@, written here (uutils has none of these) | present |
| tar + gzip | @@dome-fetch --unpack@@, with a tar reader and gzip in Rust | present |
| findutils | uutils findutils (Rust) | pending |
| sed, gawk, grep | no mature Rust equivalents; each is a decision, not a package drop | pending |
| xz, bzip2 | Rust crates exist; the applets are thin | pending |
| procps, psmisc, util-linux, file | only the parts a chamber actually uses: @@mount@@, @@ps@@ | pending |
| shadow | unnecessary: a chamber has one identity | not needed |
| pacman + keyring | **cannot be replaced**: pacman is C++ with libarchive, curl and gpgme, and Arch packages assume an Arch userland | open problem |

The pacman row is the honest one. mise is a single static binary that can be installed from
nothing (verified from its release, digest checked). pacman is not: it is part of the distribution
it installs from. A recipe that asks for pacman packages therefore needs an Arch-compatible
chamber, which is a fat foundation by definition - or an installer of our own that can read
Arch's package format. That choice is recorded rather than hidden.

The userland is embedded only in foundations that install packages, and the applets linked are a
short list rather than all 77: a userland is a promise about what is always there, and a promise
nobody can enumerate is not one.

## What a foundation weighs

Measured, not estimated (a compressed image layer is not a footprint - it is what a registry
ships, not what a machine runs):

| Foundation | On disk | Notes |
| --- | --- | --- |
| **bare (ours)** | **20.5 MiB** | kernel 10.8 + initramfs 9.7; installs mise and Node |
| alpine minirootfs | 3.3 MiB archive (~9 MiB unpacked) | plus our kernel |
| debian bookworm rootfs | ~30 MiB archive (~120 MiB unpacked) | plus our kernel |
| arch bootstrap | 121.7 MiB archive (~700 MiB unpacked) | plus our kernel |

The point of the table is that size is not the reason to adopt a distribution base: the bare
foundation is already smaller than any of them and demonstrably installs a package manager and a
toolchain. A base is worth carrying for *compatibility* - pacman, apt, the AUR, glibc, prebuilt
binaries - not for saving space.

So a base is a recipe choice, made explicitly:

```toml
[foundation]
base = "bare"      # bare | alpine | debian | arch; the default is bare
```

The rules that keep it honest:

- **bare stays the default.** It is the smallest surface, and it is the one with no distribution
  to inherit: what is inside is what the table above lists.
- **a base is fetched from the distribution's own signed tarball**, pinned by digest, and verified
  before it is unpacked. No registry API, no image layers, no vendor script.
- **the kernel is always ours.** A base changes the userland, never the perimeter.
- **what a base is for is written down** in @@dome base list@@ with its size and what it buys, because
  a user choosing one should know what they are dealing with.

The userland in this document is what @@bare@@ is made of. A base does not replace it; it is the
alternative for the cases where a distribution's package ecosystem is the point.

## Tools, in mise's own words

mise has around twenty backends - asdf, aqua, cargo, conda, dotnet, forgejo, gem, github,
gitlab, go, http, npm, pypi, s3, spm, ubi, vfox, packslip, spinel - and every tool can carry
options: components, targets, `asset_pattern`, `npm_args`, and the rest of its vocabulary.

Translating that into command-line arguments would mean following mise's releases and supporting
a subset forever. So the foundation carries a @@mise.toml@@ written from the recipe, and the
chamber runs @@mise install@@ with no arguments. Whatever mise supports, this supports - because
mise is doing the reading, not a translator we maintain.

```toml
[runtime]
tools = { node = "20", "aqua:BurntSushi/ripgrep" = "14", python = { version = "3.12" } }
```

What this does **not** yet do: tasks and hooks (@@mise run@@), environment variables from
mise.toml, and putting the installed tools on the PATH of the workload. The last one is the
next piece: @@mise reshim@@ plus a shims directory on PATH is what makes @@node@@ a command rather
than a path.

## Who a chamber runs as

The host's user, by default. A chamber is the host inside a cage, not a separate machine with its
own accounts: the same name, the same numeric uid and gid, and a home of its own. Files a project
writes keep their owner instead of becoming root-owned, which is the whole reason the identity is
resolved at build time and recorded in the image as @@/etc/dome/user@@.

Root remains available as @@[user] mode = "root"@@ for an image that installs packages and is then
discarded, and @@mode = "custom"@@ for a fixed account.

The image also carries a trust store (@@/etc/ssl/certs/ca-certificates.crt@@, copied from the host)
and points @@SSL_CERT_FILE@@ at it, because a tool that speaks TLS should not have to trust only its
own bundled roots. The default base does not need a package manager to get one: a certificate
bundle is data, and it comes from the distribution of certificates rather than from a distribution
of packages.

## What is deliberately not supported

mise's task runner (@@mise run@@), its hooks, and @@[env]@@ from a @@mise.toml@@ are not part of an image.
They describe how a developer works in a project, not what has to be installed for the project to
exist. A chamber installs tools; running tasks is the application's business, and the image stays
smaller and more predictable for the choice.

## Running the tests offline

A plain @@cargo test@@ touches no network. The one test that installs a package manager into a
chamber pulls about 100 MB (the manager's release, then a toolchain), so it is marked @@#[ignore]@@:

```
cargo test -- --ignored          # the full end-to-end proof, when the network is available
```

Everything else builds images, parses recipes and drives the engine without a socket, so a machine
with no connection - or a metered one - can still run the whole suite.

## The filesystem a chamber writes to

ext4, with the journal switched off (@@-O ^has_journal@@).

The comparison that decided it: ext4 uses extents and a multiblock allocator, so a large file
costs one record rather than one pointer per block, and it indexes directories with an htree, so a
directory with many files stays fast. ext2's advantage is simpler metadata - which matters to the
*formatter*, not to the guest. The journal is the part a sandbox can decline: it buys crash
durability for the last metadata change, and pays for it on every change.

Rejected, and why:

| Filesystem | Why not |
| --- | --- |
| btrfs | cheap snapshots would suit chambers, but it is far too large to hand-roll |
| F2FS | built for flash translation layers; a file image is not one |
| FAT, exFAT | no permissions and no symlinks, so it cannot hold a project |
| EROFS, squashfs | read-only; the right shape for an immutable base, not for writes |
| XFS | extents and B+ trees like ext4, but a much larger implementation and no shrinking |

The image is formatted by Dome's own formatter (@@crates/dome-cli/src/ext2.rs@@): the layout is
ext2's, which the kernel's ext4 driver mounts, and @@e2fsck@@ is asked to agree with it in the test
suite. No host tool is needed. (The paragraph below records what this replaced.)

The image was once formatted by the host's @@mke2fs@@ at build time. That is a build tool, in the
same category as a compiler, and writing a formatter is a task of its own (T83) rather than a
blocker: it changes what a *build* needs, not what a *chamber* can do.

## The share

Two ways to show a host directory inside a chamber, and the choice is not a matter of taste:

- **virtio-fs** needs a FUSE server on the host and a daemon to supervise it. It is the fastest
  and the most faithful (it passes through the host's own semantics), at the cost of a second
  process per aperture and a protocol far larger than the one we need.
- **9p over virtio** is spoken by the kernel already (@@CONFIG_9P_FS@@); a server is a file
  server we implement in the engine, in the same place as the network and block devices.

### Declaring a share

A share is declared, never assumed:

```toml
[share]
path = "."                 # ".", "~/project", "../shared", or an absolute path
at = "/work"               # optional; /work otherwise
```

A path is written the way a person writes it and resolved once, at build time, **against the recipe's
own directory** - never against the working directory, so the same recipe means the same directory
wherever it is run from. `~` is the user's home, because that is what it means everywhere else. The
mount point inside the chamber must be absolute.

The build writes two halves of one fact: the image carries the mount point at `/etc/dome/share`, and
the foundation directory records which host directory belongs there, resolved. A directory can travel
between machines; a host path inside an image cannot. The launcher reads that record, the same way it
finds a disk beside the initramfs.

The architecture calls this an aperture - the one door in the wall. The configuration says "share",
because that is the word a person uses.

This project takes **9p**, for the reason it takes everything else: the surface is ours, it is
small enough to enumerate, and there is no daemon to trust. If the aperture ever needs to be as
fast as virtio-fs, that is a measurement to make then, not a default to adopt now.
