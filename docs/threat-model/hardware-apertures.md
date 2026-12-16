# Hardware apertures: threat model

Status: **HIGH RISK**. This is the gate every hardware aperture must pass, not evidence that
one is safe or that all of them ship. Read with [ADR 0002](../adr/0002-isolation-model.md),
[the device set](../device-set.md), [the sentinel protocol](../sentinel.md) and
`.rules/apertures.md`.

> **Hardware apertures are HIGH RISK and require explicit opt-in. No hardware aperture is
> safe.** The opt-in belongs to the host owner and is written in the blueprint; a chamber
> cannot grant itself one.

## The rule

- **Off by default.** A closed policy has no host paths, no GPIO lines and
  `device_access = disabled`. A blueprint that declares nothing gets nothing. `virtio_only` is
  the pinned virtual device set and no host hardware.
- **An aperture is a hole in the minimal device set.** A baseline chamber sees a 16550 UART,
  virtio-mmio, virtio-blk and an initramfs-loaded kernel: no PCI hole, no USB, no GPU, no
  PS/2. A real device is a security decision, not a feature toggle (ADR 0002, A).
- **Every family needs this entry.** PCI, USB, GPU and GPIO may ship only after the controls
  below exist and are fuzzed. A new hardware family without a section here does not ship.
- **Refuse, never degrade.** If the host cannot enforce the precondition, launch fails with a
  typed error. For DMA apertures that is `EngineError::IoMmuUnavailable`. There is no
  warning-and-continue path and no fallback to an emulated device.
- **The guest's word is never permission.** Sentinel messages are hints (see
  [sentinel.md](../sentinel.md)). A guest cannot open, widen or talk the host into an aperture.

## Assets and adversaries

What an aperture puts at risk:

- the host kernel and userspace, and the physical machine around them;
- every other chamber on the host, including its RAM, disks and keys;
- host availability — CPU time, memory and I/O throughput;
- whatever is physically wired to the host's GPIO header or USB ports.

Two adversaries, and the case where they coincide:

1. **A compromised chamber.** It owns its guest kernel and drivers. It can program every
   aperture it was given, submit arbitrary descriptors, commands or ring entries, send
   malformed protocol traffic, and try to make a real device perform DMA. It cannot read host
   memory except through what an aperture exposes.
2. **An attacker with physical access.** They can open the case, insert USB, USB4 or
   Thunderbolt devices, probe the GPIO header, short pins and inject voltage. They can already
   compromise the host by other means; the aperture decides what they can additionally do to a
   running chamber. The model never pretends software contains a desk-side attacker.
3. **Both at once.** A compromised chamber driving real hardware that a physically present
   attacker can influence or supply is the passthrough worst case: DMA and electrical effects
   on one side, guest control on the other.

Assumptions, so they are not mistaken for guarantees:

- Host root can read chamber memory; the reference host has no SEV-SNP or TDX (ADR 0002). No
  aperture grants host-to-chamber confidentiality.
- Device firmware and the device hardware are untrusted. The host does not audit them, and a
  passed-through device's firmware may be older, malicious or reflashable from the chamber.
- A physically open machine is compromised. The aperture does not change that.

## Why DMA is the boundary

Real PCIe devices, GPUs, xHCI controllers and USB4/Thunderbolt tunnels are bus masters: they
issue memory reads and writes directly. Without an IOMMU, a device that a compromised chamber
can program can read or overwrite host kernel memory and other chambers' RAM. That ends the
isolation the product exists to provide.

The baseline devices in [device-set.md](../device-set.md) do not have this problem: they are
models, not bus masters. Guest requests reach the engine's own code, inside the engine cage,
which bounds what they can touch. Passthrough puts the bus master itself behind the guest,
which is why it is a different risk class from file mounts or a brokered GPIO line.

IOMMU isolation is necessary but not sufficient. It confines a device only when all of these
hold: the IOMMU is enabled and enforced in firmware and kernel; the device is alone in its
isolation group; interrupt remapping is on; peer-to-peer traffic is mediated; and translations
are invalidated strictly. `iommu=off`, `iommu=pt`, a disabled IOMMU unit or a firmware bypass
is not containment.

## PCI passthrough

A chamber receives the PCI function itself: configuration space, BARs, interrupts and
bus-master DMA. The guest driver programs it directly, so both the guest and the device
firmware are hostile inputs to the host.

**IOMMU isolation.** The host installs a per-device I/O page table that maps only the aperture's
memory window. Every other host address must fault at the IOMMU. This is the single control
that keeps a malicious device inside its sandbox; without it, PCI passthrough is equivalent to
giving the chamber DMA rights over host RAM.

**DMA attacks.** A compromised chamber can reprogram descriptor rings or BARs so the device
reads and writes memory outside its window. Malicious device firmware can do the same without
waiting for the guest. An attacker with physical access adds their own DMA-capable card. Interrupt
remapping is part of the defence: without it, a device may inject crafted MSI/MSI-X interrupts
into host memory. Strict translation invalidation matters too, so a device cannot keep using
a stale mapping after the host revokes it.

**ACS limitations.** PCIe Access Control Services (ACS) is what stops peer-to-peer transactions
between devices behind the same root port or switch. Consumer firmware often omits ACS or
implements it incompletely. Without it, two devices in the same topology can reach each other
outside the host's intended routing, and the kernel's IOMMU group includes both; assigning one
does not isolate it from its neighbour. Passing `pcie_acs_override` is not a mitigation: it
makes the kernel report artificial groups while the hardware still allows the traffic. A host
with missing or broken ACS on the path is refused, not worked around.

**IOMMU groups.** An IOMMU group is the kernel's unit of isolatable devices, derived from the
topology and ACS. A device alone in its group is the minimum precondition. A group holding more
than one device is unsafe for assignment; a device in no group has no IOMMU isolation at all.
`dome-host-linux` probes `/sys/kernel/iommu_groups` and reports candidates as `missing-iommu`,
`unsafe-iommu-group`, or `ready-for-explicit-opt-in` — the last is still only ready to be
considered, never safe.

**This host.** ADR 0002 records **zero exposed IOMMU groups** on the reference Intel host. Every
PCI candidate there is `missing-iommu`, and the Linux engine refuses
`device_access = explicit_apertures` with `IoMmuUnavailable`. PCI passthrough is refused on
that host, not offered with a warning.

## USB passthrough

USB is not a passive serial link. A USB device runs firmware, speaks descriptors and class
protocols, and can be a computer in its own right; USB4 and Thunderbolt ports can tunnel PCIe.
There are two shapes, and both are hardware apertures: assign the xHCI controller (PCI
passthrough), or proxy an individual device through the host's USB stack.

**Device firmware attacks.** A malicious or compromised device controls its descriptors and
responses. It can exploit bugs in whatever parses them — the host kernel's USB stack for a
proxied device, or the guest's stack plus the host's device proxy. It can also impersonate a
HID keyboard for input injection, a network adapter, or storage, and can present a composite
device with more functions than the blueprint named. Anything that parses device-supplied
descriptors and transfers is attack surface; rate limiting and review do not make the firmware
trusted.

**xHCI.** A USB host controller is a PCIe bus master. If the chamber owns the controller, it
owns the controller's DMA rings, so the controller's IOMMU group, interrupt remapping and ACS
position apply exactly as for any PCI device. A controller shared with the host's own
keyboard, disk or network ports cannot be handed over at all: those devices sit in the same
group and remain reachable. Port hotplug at runtime also matters — a cable plugged in after
launch adds a device to a controller the guest controls and must not silently become part of
the aperture.

**DMA via USB4/Thunderbolt.** USB4 and Thunderbolt carry PCIe tunnels, so a USB-C port is a
PCIe attachment point. A connected dock or device can be a bus master. That DMA is contained
only by an enforced IOMMU with suitable groups and by the platform's Thunderbolt/DMA
protection policy; a host with no IOMMU groups cannot contain it. The fact that the connector
is labelled USB does not lower the IOMMU requirement.

**Mitigations.** Enforced IOMMU with an isolated controller group for controller assignment;
an explicit, named device allowlist and IOMMU containment for per-device assignment; no
automatic acceptance of new devices after launch; strict reset of the controller between
chambers; and explicit opt-in required before either shape runs. On the reference host USB
passthrough is refused with the same DMA refusal as PCI.

## GPU passthrough

A GPU is the largest device a chamber can be handed: its own firmware, command processors,
large or resizable BARs, often audio, USB-C or Thunderbolt functions on the same card, and a
dedicated memory space. Passing it through puts the guest's graphics driver directly in
control, and the device's firmware remains an opaque, potentially vulnerable component on the
host's PCIe fabric.

**GPU memory isolation.** Guest VRAM lives in device memory, but the GPU also reads and writes
system memory and can address peer devices. Those transfers need the same enforced IOMMU
containment as any PCIe master. GPU memory is not confidential from the host and is not
cleared by a driver reset: VRAM, caches and firmware state can survive a chamber, so the same
GPU must not be recycled to another chamber without an explicit reset-and-clear path the
platform actually provides. Partitioned sharing (SR-IOV/vGPU) is a separate hardware feature
and is not assumed; absent it, one GPU belongs to one chamber at a time.

**Render exploit surface.** Guests submit GPU command streams and shaders to firmware and the
command processor. Those parsers are complex and vendor firmware is not audited by Dome; a
malformed stream can hang, reset or compromise the GPU, and a compromised GPU is a DMA master.
Full passthrough removes the host's graphics driver from the guest's command path, which
reduces one host-side parser, but it does not remove the firmware, the device's DMA, or the
reset and recovery problem. Other functions on the same card often share its IOMMU group; a
shared group makes clean assignment impossible without per-function ACS.

**Mitigations.** The PCI preconditions (enforced IOMMU, isolated group, interrupt remapping,
no ACS override); VFIO strict mode; reset and sanitisation of VRAM and device state around
every use; no sharing between chambers without hardware partitioning; and explicit opt-in
required. The reference host exposes zero IOMMU groups and no confidential memory, so GPU
passthrough is refused there.

## GPIO

A GPIO aperture brokers line operations between a virtual GPIO device in the chamber and a
host GPIO chip (via a libgpiod-style broker). It is **proxying, not board emulation**: Dome does
not emulate Raspberry Pi registers or promise board compatibility, and the guest never gets raw
SoC register access. The broker binds each declared line, enforces its direction, and applies
the configured rate limit.

GPIO is not a DMA aperture and no IOMMU contains it, but it is still HIGH RISK because its
effects are physical. Its threats are electrical, not memory-safety:

- **Electrical attacks.** A compromised chamber can toggle a declared output at the wrong
  moment or leave a relay, motor, heater or valve energised, causing physical damage or an
  unsafe state. Input lines are untrusted channels from the physical world: a guest can infer
  attached hardware from them, and a physically present attacker can forge sensor readings.
  Direction enforcement stops a read of an output line from being accepted; it does not stop
  an output from driving a load.
- **Short circuits.** Driving a line into a shorted wire, a conflicting external driver or a
  miswired header can overstress the SoC or the attached circuit. Software can refuse
  direction changes it was not granted, but it cannot see or limit current. Rate limiting
  bounds how fast software toggles a line; it does not prevent one damaging transition.
- **Voltage injection.** A physically present attacker can apply voltage above the pin's
  tolerance, back-power the board through a GPIO pin, or use ESD/latch-up to disturb the host.
  No broker, direction check or rate limit can prevent that; it needs hardware protection such
  as level shifters, series resistors, clamps and isolation.

**Mitigations.** Closed default; a named host line and guest line for every aperture; direction
enforced per declared line; rate limiting when configured; no raw register or unlisted line
access; explicit opt-in required for every declared line; and a physical design that does not
expose power or unprotected pins to untrusted wiring. Because physical access defeats all
software controls here, a chamber must not treat GPIO input as trustworthy.

## Mitigations

| Control | What it does | What it does not do |
| --- | --- | --- |
| **IOMMU enforcement** | Confines every DMA-capable device to its I/O page table; required for PCI, USB and GPU | Does not fix missing ACS, peer-to-peer holes or shared groups |
| **VFIO strict mode** | Binds the device to `vfio-pci` with strict I/O translation (synchronous IOTLB invalidation), and refuses unsafe interrupt remapping or no-IOMMU operation | Does not replace a correct IOMMU group or reset path |
| **Rate limiting** | Bounds per-device I/O work and GPIO `rate_limit_hz` so a runaway chamber cannot starve the host | Cannot stop a single unsafe GPIO transition or a DMA breach |
| **Explicit opt-in** | Every aperture is declared by the owner; DMA needs `device_access = "explicit_apertures"` plus the device, GPIO needs each line and direction | Is not a claim that the aperture is safe |
| **Reset and sanitise** | Device reset/FLR, VRAM or firmware-state clearing between uses, one GPU per chamber without hardware partitioning | Firmware bugs and residual state can survive if the hardware offers no reliable reset |
| **Availability caps** | Per-chamber CPU, memory and pid limits, plus device I/O limits | Does not make a compromised device trustworthy |

Per family, the bottom line:

| Aperture | DMA-capable | Required precondition | Opt-in | Reference host (0 IOMMU groups) |
| --- | --- | --- | --- | --- |
| **PCI** | yes | Enforced IOMMU, solo group with working ACS, interrupt remapping, VFIO strict mode | explicit opt-in required | **refused** (`IoMmuUnavailable`) |
| **USB** | yes, via xHCI or USB4/Thunderbolt | Same as PCI, plus an isolated controller or a named device allowlist | explicit opt-in required | **refused** |
| **GPU** | yes | Same as PCI, plus reliable reset/sanitisation and no cross-chamber sharing | explicit opt-in required | **refused** |
| **GPIO** | no, proxied | Line allowlist, direction enforcement, rate limit, hardware protection from wiring faults | explicit opt-in required | not gated on IOMMU; still HIGH RISK |

## Enforcement status and open limits

The policy is enforced where the implementation exists, and the gaps are stated rather than
hidden:

- `dome-host-linux` probes `/sys/kernel/iommu_groups` and `/dev/vfio`, and classifies PCI
  candidates as `missing-iommu`, `unsafe-iommu-group` or `ready-for-explicit-opt-in`. On the
  reference host it reports zero groups (ADR 0002).
- The Linux engine refuses `explicit_apertures` when the host does not enforce an IOMMU,
  returning `EngineError::IoMmuUnavailable` before any launch work. It does not yet enforce
  the per-device group, ACS, interrupt-remapping or VFIO-strict checks described above; those
  are gates a real device aperture must implement before one may ship.
- GPIO declarations parse and validate direction and rate limit, and the broker is a separate
  M7 deliverable. Until the broker exists, a declared GPIO line is not a working aperture and
  must not be presented as one.
- Not covered by this model: the host's own firmware and IOMMU implementation bugs; physical
  attacks on the case, RAM or buses; supply-chain and pre-existing malicious device firmware;
  confidential guest memory (requires SEV-SNP or TDX, absent here); and file, display or
  serial apertures, each of which needs its own review before shipping.
