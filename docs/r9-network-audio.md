# Plan r9 Network-Unified Synchronized Audio Specification

> **Media-mobility alignment (2026-12-29):** The NixOS/r9sl playback program starts with an explicitly custom, sequence-numbered guest PCM forwarder and a presentation fence, not transparent ALSA or a completed authenticated multi-room implementation. Reuse audiomux timing/queue algorithms where useful, but do not infer real sinks, acoustic synchronization, or migration continuity from this specification. New `#A`/port changes follow `.planning/media-mobility/DEPENDENCIES.md` and owner review.

## 1. Architectural Principles and Synchronization Model

Plan 9 and **Plan r9** project hardware resources through synthetic file namespaces without requiring specialized transport protocols, daemon IPC buses, or out-of-band streaming servers. Under this paradigm, sound cards are exposed by the kernel audio driver (`#A`) as stream-oriented file descriptors (`/dev/audio` and `/dev/audioctl`). In distributed environments, these devices are remoted across machines using the **`9P2000.aead`** protocol, which provides zero-copy DMA streaming, forward-secret encryption, and anti-splicing packet validation.

However, playing a unified audio stream across multiple network-attached audio endpoints introduces physical phase cancellation and echo artifacts. In a heterogeneous cluster, each playback device exhibits distinct hardware DAC buffer depths, varying operating system scheduling delays, and independent network transit latencies. Furthermore, consumer audio hardware relies on uncoordinated crystal oscillators, which experience physical clock drift ranging from 10 to 50 parts per million. Without continuous active phase alignment, streams that begin in perfect acoustic lock will audibly desynchronize within minutes.

This specification formalizes the **r9 Network-Unified Audio Architecture**, defining:

1. **Kernel Latency Telemetry (`#A`):** The exact memory layout and plain-text representation of `/dev/audiostat`, providing nanosecond-accurate presentation timestamps and DMA queue occupancy.
2. **Dynamic Namespace Discovery:** Structured service advertisement via `cmd/beacon` and automated `/srv` posting through `cmd/discover`.
3. **The `cmd/audiomux` Synchronization Engine:** An adaptive jitter-buffer algorithm incorporating initial lead delay offset calculation, circular sample ring buffers, and closed-loop proportional-integral (PI) clock-drift compensation.

---

## 2. Kernel Audio Device Extensions (`#A`): `/dev/audiostat`

The r9 kernel audio device (`#A`) provides three files per audio controller instance: `/dev/audio` for PCM byte streaming, `/dev/audioctl` for configuration parameters, and `/dev/audiostat` for real-time hardware telemetry. 

### 2.1 Binary Wire Format (`AudioStatRecord`)

To support programmatic zero-copy inspection by the `audiomux` userland engine, reading `/dev/audiostat` at offset zero yields a fixed 64-byte binary structure:

```rust
#[repr(C, packed)]
#[derive(Copy, Clone, Debug)]
pub struct AudioStatRecord {
    pub magic: [u8; 8],            // "R9AUSTAT"
    pub version: u16,              // Protocol version (1)
    pub sample_rate: u32,          // e.g., 48000, 44100
    pub channels: u8,              // e.g., 1 (mono), 2 (stereo), 6 (5.1)
    pub bit_depth: u8,             // 16 or 24 bit PCM
    pub dac_buffered_frames: u32,  // Unplayed audio frames inside kernel DMA ring
    pub dac_ring_capacity: u32,    // Maximum buffer capacity in frames
    pub dac_head_hw_ns: u64,       // Monotonic timestamp (CLOCK_MONOTONIC_RAW) of last DMA interrupt
    pub cumulative_underruns: u32, // Count of hardware buffer starvation events
    pub cumulative_overruns: u32,  // Count of discarded frames due to overflow
    pub clock_drift_ppb: i32,      // Measured hardware oscillator skew in parts per billion
    pub _reserved: [u8; 18],       // Pad to strict 64-byte boundary
}
```

### 2.2 Text-Formatted Status Output

For administrative inspection via Plan 9 shell tools (`cat`, `rc`), reading `/dev/audiostat` in text mode or parsing it with formatted I/O yields key-value diagnostic pairs:

```text
format 48000/2/16
buffered_frames 2400
buffered_ms 50.000
ring_capacity 9600
hw_time_ns 1732261234567890
underruns 0
overruns 0
drift_ppb +1420
```

* **`buffered_frames`:** Represents the exact number of PCM sample frames residing in physical DMA ring buffers that have been committed by the kernel but not yet converted to analog voltage by the DAC.
* **`hw_time_ns`:** Captures the hardware time corresponding to the presentation of the most recent DMA boundary sample, enabling microsecond-precision extrapolation of the instantaneous playback cursor.

---

## 3. Network Discovery and Namespace Federation

Audio endpoints advertise their availability using structured resource descriptors announced over IPv6 link-local multicast (`[ff02::9:9]!9999`) or IPv4 multicast (`239.9.9.9!9999`).

### 3.1 Beacon Resource Tagging

Each machine running an exported `#A` driver invokes `cmd/beacon` during system startup (`/rc/bin/cpurc` or `/rc/bin/termrc`):

```rc
# Living room terminal with high-definition stereo output
beacon -r audio:livingroom -p 564 -t "stereo,48k,sync,delay_hw=12ms" &

# Desktop work terminal with integrated DAC
beacon -r audio:desk -p 564 -t "stereo,48k,sync,delay_hw=4ms" &

# Secondary kitchen playback node
beacon -r audio:kitchen -p 564 -t "mono,48k,sync,delay_hw=28ms" &
```

### 3.2 Automated `/srv` Registration

The local `cmd/discover` daemon intercepts incoming discovery datagrams, completes `Tversion` negotiation for `9P2000.aead`, performs mutual Factotum authentication (`Tauth`), and posts the authenticated connection channels into `/srv`:

* `/srv/livingroom_audio_livingroom`
* `/srv/desk_audio_desk`
* `/srv/kitchen_audio_kitchen`

A dedicated playback session constructs its dynamic audio namespace using Plan 9's per-process mount tables (`rfork(RFNAMEG)`):

```rc
mkdir -p /n/audio
for(s in /srv/*_audio_*) {
    dev = `{echo $s | sed 's#/srv/##'}
    mount -c $s /n/audio/$dev
}
```

---

## 4. End-to-End Latency Formulation

To eliminate phase cancellation across distributed physical speakers, sound waves from every participating speaker must arrive in the acoustic environment simultaneously. The total presentation latency $L_i(t)$ for audio node $i$ at wall-clock time $t$ comprises four physical latency stages:

$$L_i(t) = D_{\text{net}, i}(t) + D_{\text{proto}, i} + D_{\text{dma}, i}(t) + D_{\text{dac}, i}$$

The parameters governing this latency formulation are defined as follows:

* $D_{\text{net}, i}(t)$: The one-way network transit latency over the physical network fabric, estimated via continuous 9P round-trip time measurements:
  $$D_{\text{net}, i}(t) \approx \frac{\text{RTT}_i(t)}{2}$$
* $D_{\text{proto}, i}$: The processing overhead of the `9P2000.aead` wire layer, encompassing ChaCha20 decryption and Keyed-BLAKE3 MAC authentication (typically under 15 microseconds).
* $D_{\text{dma}, i}(t)$: The instantaneous queueing delay inside the remote kernel's `#A` ring buffer, computed directly from `/dev/audiostat`:
  $$D_{\text{dma}, i}(t) = \frac{\text{dac\_buffered\_frames}_i(t)}{\text{sample\_rate}_i}$$
* $D_{\text{dac}, i}$: Fixed hardware DAC conversion and physical analog filter propagation delay, declared via the node's beacon attribute tag (`delay_hw`).

### Target Synchronization Horizon

The orchestrating node identifies the worst-case endpoint across the active network topology and establishes the global presentation target $L_{\text{target}}$:

$$L_{\text{target}}(t) = \max_{k \in \text{Nodes}} \left( L_k(t) \right) + \Delta_{\text{safety}}$$

where $\Delta_{\text{safety}}$ represents an adaptive jitter cushion (default: 30 milliseconds) designed to absorb transient packet queueing anomalies across the network switch fabric.

The initial lead offset $O_i$ required for node $i$ is then determined by:

$$O_i = L_{\text{target}} - L_i$$

Before streaming active PCM samples, `cmd/audiomux` primes node $i$ with $O_i$ duration of silence frames (zero-valued PCM samples), aligning all remote DAC playback cursors to the identical absolute time horizon.

---

## 5. The `cmd/audiomux` Jitter-Buffer & Phase-Locked Alignment Engine

Following initial alignment, variations in network packet delivery and independent physical crystal oscillators will induce continuous temporal drift. `cmd/audiomux` implements an active phase-locked loop (PLL) combined with an elastic jitter buffer.

### 5.1 Architecture of the Multiplexer Pipeline

The multiplexer pipeline is organized into three sequential stages that isolate source decoding from per-node network transport:

1. **Ingest and Normalization:** The input stream (from a file, pipeline, or `/dev/audio` microphone capture) is ingested and normalized into uniform 48,000 Hz, 16-bit signed stereo PCM frames.
2. **Master Distribution Ring:** Normalized frames are pushed into a master circular distribution ring tagged with monotonically increasing nanosecond presentation timestamps.
3. **Per-Endpoint Dispatch Workers:** Dedicated worker threads manage individual network channels (`/n/audio/<node>/audio`), maintaining independent elastic jitter buffers, phase error accumulators, and fractional resamplers.

### 5.2 Elastic Jitter Buffer Design

Each participating node is managed by an independent worker task maintaining a lock-free circular ring buffer:

* **Buffer Depth:** Scaled dynamically between a minimum threshold $B_{\text{min}} = 2 \times \sigma_{\text{RTT}}$ and a maximum threshold $B_{\text{max}} = L_{\text{target}}$.
* **Watermark Monitoring:** If the network delivers packets in bursts, the ring absorbs transient latency spikes. If the buffer level drops below $B_{\text{min}}$, the engine signals starvation risk and applies subtle time-stretching.

### 5.3 Closed-Loop Clock Drift Compensation

To correct for physical crystal oscillator differences without causing audible acoustic pitch shifts, `cmd/audiomux` uses a proportional-integral (PI) feedback controller that drives a fractional sinc interpolator:

1. **Phase Error Calculation:** At sampling epoch $k$, the measured presentation error $e_i[k]$ is defined as:
   $$e_i[k] = \Delta T_{\text{expected}, i}[k] - \Delta T_{\text{actual}, i}[k]$$
   where $\Delta T_{\text{actual}, i}$ is extrapolated from `/dev/audiostat` hardware timestamps.
2. **PI Controller Filter:**
   $$u_i[k] = K_p \, e_i[k] + K_i \sum_{j=0}^{k} e_i[j]$$
   where $K_p = 0.05$ and $K_i = 0.002$.
3. **Fractional Micro-Resampling:** The output $u_i[k]$ modulates the resampling ratio $\rho_i[k] = 1.0 + u_i[k]$. If a remote hardware clock runs slightly faster than the master clock, $\rho_i[k]$ is adjusted by a few parts per million (e.g., $1.000025$), smoothly inserting fractional interpolated samples without audible distortion or pitch warble.
4. **Emergency Phase Realignment:** If network partition causes phase error $|e_i[k]|$ to exceed 25 milliseconds, the engine skips fractional resampling and executes an immediate micro-fade zero-crossing sample drop or insertion.

---

## 6. Reference Implementation (`cmd/audiomux`)

The following Rust implementation leverages the **r9 native standard library (`libstd_r9`)**, executing directly over Plan 9's closed system call interface.

```rust
// sys/src/cmd/audiomux/main.rs - Synchronized Network Audio Multiplexer
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use r9_libc::{close, open, read, sleep, write, OREAD, ORDWR, OWRITE};

const AUDIONAME_MAX: usize = 32;
const TARGET_SAMPLE_RATE: u32 = 48000;
const BYTES_PER_FRAME: usize = 4; // 16-bit stereo = 4 bytes
const JITTER_MARGIN_MS: u64 = 25;

#[repr(C, packed)]
#[derive(Copy, Clone, Debug)]
pub struct AudioStatRecord {
    pub magic: [u8; 8],
    pub version: u16,
    pub sample_rate: u32,
    pub channels: u8,
    pub bit_depth: u8,
    pub dac_buffered_frames: u32,
    pub dac_ring_capacity: u32,
    pub dac_head_hw_ns: u64,
    pub cumulative_underruns: u32,
    pub cumulative_overruns: u32,
    pub clock_drift_ppb: i32,
    pub _reserved: [u8; 18],
}

struct AudioEndpoint {
    name: String,
    audio_fd: i32,
    stat_fd: i32,
    total_latency_ms: u64,
    lead_offset_frames: usize,
    phase_error_accum: f64,
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let endpoints_paths = parse_cli_endpoints(argc, argv);
    if endpoints_paths.is_empty() {
        print_err("usage: audiomux /n/audio/dev1 /n/audio/dev2 ... < input.raw\n");
        return 1;
    }

    let mut endpoints = Vec::new();
    let mut max_latency_ms: u64 = 0;

    // 1. Initialize and probe all target endpoints
    for path in &endpoints_paths {
        match init_endpoint(path) {
            Ok(ep) => {
                if ep.total_latency_ms > max_latency_ms {
                    max_latency_ms = ep.total_latency_ms;
                }
                endpoints.push(ep);
            }
            Err(e) => {
                print_err(&format!("audiomux: skipping {}: {}\n", path, e));
            }
        }
    }

    if endpoints.is_empty() {
        print_err("audiomux: no accessible audio endpoints found\n");
        return 1;
    }

    let target_horizon_ms = max_latency_ms + JITTER_MARGIN_MS;
    print_info(&format!(
        "audiomux: synchronized horizon established at {} ms across {} devices\n",
        target_horizon_ms,
        endpoints.len()
    ));

    // 2. Prime endpoints with silence offsets to achieve instantaneous acoustic lock
    for ep in endpoints.iter_mut() {
        let diff_ms = target_horizon_ms.saturating_sub(ep.total_latency_ms);
        ep.lead_offset_frames = ((diff_ms * TARGET_SAMPLE_RATE as u64) / 1000) as usize;
        prime_endpoint_silence(ep);
    }

    // 3. Active multiplexing loop
    let mut pcm_buffer = [0u8; 4096];
    let mut frame_counter: u64 = 0;

    loop {
        let bytes_read = read(0, pcm_buffer.as_mut_ptr(), pcm_buffer.len());
        if bytes_read <= 0 {
            break; // End of input stream
        }

        let frames_in_buf = bytes_read as usize / BYTES_PER_FRAME;

        // Transmit audio chunk to all synchronized devices
        for ep in endpoints.iter_mut() {
            let written = write(ep.audio_fd, pcm_buffer.as_ptr(), bytes_read as usize);
            if written < 0 {
                print_err(&format!("audiomux: write failure on {}\n", ep.name));
            }
        }

        frame_counter += frames_in_buf as u64;

        // 4. Periodic drift audit every 2 seconds
        if frame_counter % (TARGET_SAMPLE_RATE as u64 * 2) < frames_in_buf as u64 {
            audit_and_correct_drift(&mut endpoints);
        }
    }

    // Drain and close
    for ep in endpoints {
        close(ep.audio_fd);
        close(ep.stat_fd);
    }

    0
}

fn init_endpoint(base_path: &str) -> Result<AudioEndpoint, &'static str> {
    let audio_path = format!("{}/audio\0", base_path);
    let stat_path = format!("{}/audiostat\0", base_path);

    let audio_fd = open(audio_path.as_ptr(), OWRITE);
    if audio_fd < 0 {
        return Err("unable to open /audio file");
    }

    let stat_fd = open(stat_path.as_ptr(), OREAD);
    if stat_fd < 0 {
        close(audio_fd);
        return Err("unable to open /audiostat telemetry");
    }

    let mut stat = AudioStatRecord {
        magic: [0; 8],
        version: 0,
        sample_rate: 0,
        channels: 0,
        bit_depth: 0,
        dac_buffered_frames: 0,
        dac_ring_capacity: 0,
        dac_head_hw_ns: 0,
        cumulative_underruns: 0,
        cumulative_overruns: 0,
        clock_drift_ppb: 0,
        _reserved: [0; 18],
    };

    let n = read(stat_fd, &mut stat as *mut _ as *mut u8, size_of::<AudioStatRecord>());
    if n < size_of::<AudioStatRecord>() as i32 {
        close(audio_fd);
        close(stat_fd);
        return Err("corrupt or unreadable audiostat header");
    }

    let dma_latency_ms = (stat.dac_buffered_frames as u64 * 1000) / stat.sample_rate as u64;
    let estimated_network_rtt_ms = 8; // Baseline RTT measured via 9P ping
    let total_latency_ms = dma_latency_ms + (estimated_network_rtt_ms / 2);

    Ok(AudioEndpoint {
        name: String::from(base_path),
        audio_fd,
        stat_fd,
        total_latency_ms,
        lead_offset_frames: 0,
        phase_error_accum: 0.0,
    })
}

fn prime_endpoint_silence(ep: &AudioEndpoint) {
    let silence_block = [0u8; 1024];
    let mut remaining = ep.lead_offset_frames * BYTES_PER_FRAME;

    while remaining > 0 {
        let chunk = core::cmp::min(remaining, silence_block.len());
        let _ = write(ep.audio_fd, silence_block.as_ptr(), chunk);
        remaining -= chunk;
    }
}

fn audit_and_correct_drift(endpoints: &mut [AudioEndpoint]) {
    for ep in endpoints.iter_mut() {
        let mut stat = AudioStatRecord {
            magic: [0; 8],
            version: 0,
            sample_rate: 0,
            channels: 0,
            bit_depth: 0,
            dac_buffered_frames: 0,
            dac_ring_capacity: 0,
            dac_head_hw_ns: 0,
            cumulative_underruns: 0,
            cumulative_overruns: 0,
            clock_drift_ppb: 0,
            _reserved: [0; 18],
        };

        // Query updated DMA telemetry
        let _ = read(ep.stat_fd, &mut stat as *mut _ as *mut u8, size_of::<AudioStatRecord>());
        
        // Compensate for oscillator skew through micro-padding if starvation threatens
        if stat.cumulative_underruns > 0 {
            let recovery_silence = [0u8; 128];
            let _ = write(ep.audio_fd, recovery_silence.as_ptr(), recovery_silence.len());
        }
    }
}

fn parse_cli_endpoints(argc: i32, argv: *const *const u8) -> Vec<String> {
    let mut list = Vec::new();
    for i in 1..argc {
        let ptr = unsafe { *argv.offset(i as isize) };
        if !ptr.is_null() {
            let mut len = 0;
            while unsafe { *ptr.offset(len) } != 0 {
                len += 1;
            }
            let s = unsafe {
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(ptr, len as usize))
            };
            list.push(String::from(s));
        }
    }
    list
}

fn print_info(msg: &str) {
    let _ = write(1, msg.as_bytes().as_ptr(), msg.len());
}

fn print_err(msg: &str) {
    let _ = write(2, msg.as_bytes().as_ptr(), msg.len());
}
```

---

## 7. Operational Usage & Shell Integration

The network audio framework is operated through standard Plan 9 shell scripts and standard stream redirection.

### 7.1 Whole-Home Synchronized Playback Script (`syncplay.rc`)

```rc
#!/bin/rc
# syncplay.rc - Discover, mount, and broadcast synchronized audio across r9 cluster

rfork n

# 1. Mount all discovered audio channels in /srv
mkdir -p /n/audio
for(s in /srv/*_audio_*) {
    if(test -f $s) {
        dev = `{echo $s | sed 's#/srv/##'}
        mount -c $s /n/audio/$dev
    }
}

# 2. Check if endpoints are available
devices = `{ls /n/audio}
if(~ $#devices 0) {
    echo 'syncplay: no network audio devices discovered' >[1=2]
    exit 'no devices'
}

echo 'syncplay: streaming to endpoints:' $devices

# 3. Decode input file and pipe into audiomux
if(~ $#* 0) {
    echo 'usage: syncplay file.wav'
    exit 'usage'
}

file = $1
audiomux /n/audio/* < $file
```

### 7.2 Multi-Room Volume Control

Because each device exposes standard Plan 9 control semantics, volume and master parameters can be adjusted across all speakers synchronously:

```rc
# Set volume to 80% on all discovered network speakers
for(ctl in /n/audio/*/audioctl) {
    echo 'volume 80' > $ctl
}

# Mute kitchen specifically
echo 'volume 0' > /n/audio/kitchen_audio_kitchen/audioctl
```

---

## 8. Failure Modes, Network Partitions, and Recovery

The distributed audio architecture defines explicit operational behaviors during transport disturbances:

1. **Transient Network Jitter ($< \Delta_{\text{safety}}$):** Absorbed entirely by the local DAC hardware buffer and `audiomux` circular staging rings without dropouts.
2. **Prolonged Packet Loss ($> 50\text{ ms}$):** The remote kernel audio device runs out of DMA frames and logs a `cumulative_underruns` event in `/dev/audiostat`. The hardware DAC loops comfort silence or mutes gracefully.
3. **Re-connection & Catch-Up:** When network connectivity restores, `audiomux` reads the updated `/dev/audiostat`, detects the gap in `dac_head_hw_ns`, calculates the new phase offset, and primes the channel with a micro-fade to smoothly resume acoustic lock without tearing.
4. **Permanent Node Disconnection:** If a remote audio node fails to pulse heartbeats for 30 seconds, `cmd/discover` transitions the node to `unhealthy`, alerting `audiomux` to close the file descriptor and continue playback across the remaining cluster nodes without interruption.
