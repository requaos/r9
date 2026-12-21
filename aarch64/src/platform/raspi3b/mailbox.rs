#![allow(dead_code)]

use core::ptr::NonNull;

use crate::deviceutil::{self, map_device_register};
use crate::regblock::RegBlock;
use crate::vm;
use port::Result;
use port::fdt::DeviceTree;
use port::mcslock::{Lock, LockNode};
use port::mem::{PhysRange, VirtRange};

#[cfg(not(test))]
use port::println;

const MBOX_READ: usize = 0x00;
const MBOX_STATUS: usize = 0x18;
const MBOX_WRITE: usize = 0x20;

const MBOX_FULL: u32 = 0x8000_0000;
const MBOX_EMPTY: u32 = 0x4000_0000;

static MAILBOX: Lock<Option<Mailbox>> = Lock::new("mailbox", None);

/// Mailbox init.  Mainly initialises a lock to ensure only one mailbox request
/// can be made at a time.
pub fn init(dt: &DeviceTree) {
    match Mailbox::new(dt) {
        Ok(mbox) => {
            let node = LockNode::new();
            let mut mailbox = MAILBOX.lock(&node);
            *mailbox = Some(mbox);
        }
        Err(msg) => {
            println!("can't initialise mailbox: {:?}", msg);
        }
    }
}

/// https://developer.arm.com/documentation/ddi0306/b/CHDGHAIG
/// https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface
struct Mailbox {
    pub mbox: RegBlock,
    req_buffer_va: VirtRange,
    req_buffer_pa: PhysRange,
}

impl Mailbox {
    fn new(dt: &DeviceTree) -> Result<Self> {
        // Allocate a page of device memory for the mailbox request/response buffer
        // TODO Split this into multiple buffers to allow parallel requests.
        let (req_buffer_va, req_buffer_pa) =
            deviceutil::alloc_device_page("mailboxbuf", vm::PageSize::Page4K)?;

        let mbox_physrange = Self::find_mbox_physrange(dt)?;
        let mbox = match map_device_register("mailbox", mbox_physrange, vm::PageSize::Page4K) {
            Ok(mbox_virtrange) => Ok(Mailbox { mbox: RegBlock::new(mbox_virtrange), req_buffer_va, req_buffer_pa }),
            Err(msg) => {
                println!("can't map mailbox {:?}", msg);
                Err("can't create mailbox")
            }
        }?;

        Ok(mbox)
    }

    /// Get the physical range required for this device
    fn find_mbox_physrange(dt: &DeviceTree) -> Result<PhysRange> {
        dt.find_compatible("brcm,bcm2835-mbox")
            .next()
            .and_then(|uart| dt.property_translated_reg_iter(uart).next())
            .and_then(|reg| reg.regblock())
            .map(|reg| PhysRange::from(&reg))
            .ok_or("can't find mbox")
    }

    fn request(&self) {
        const TIMEOUT: usize = 2_000_000;
        let mut spins = 0;
        while (self.mbox.read(MBOX_STATUS) & MBOX_FULL) != 0 {
            spins += 1;
            if spins >= TIMEOUT {
                println!("mailbox: TX full timeout");
                return;
            }
            core::hint::spin_loop();
        }

        // VideoCore accesses ARM RAM < 1 GiB uncached via the 0xC000_0000 bus alias.
        let channel = ChannelId::ArmToVc as u32;
        let vc_bus_addr = 0xC000_0000u32 | (self.req_buffer_pa.start().addr() as u32 & 0x3FFF_FFFF);
        let r = (vc_bus_addr & !0xF) | channel;
        #[cfg(not(test))]
        // SAFETY: dsb sy ensures request buffer writes reach DRAM before doorbell.
        unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) };
        self.mbox.write(MBOX_WRITE, r);

        // Wait for response
        for _ in 0..TIMEOUT {
            if (self.mbox.read(MBOX_STATUS) & MBOX_EMPTY) != 0 {
                core::hint::spin_loop();
                continue;
            }
            let response = self.mbox.read(MBOX_READ);
            if response == r {
                #[cfg(not(test))]
                // SAFETY: dsb sy orders VideoCore response reads after mailbox ack.
                unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) };
                return;
            }
        }
        println!("mailbox: RX response timeout (req={r:#x})");
    }
}

#[repr(u8)]
enum ChannelId {
    ArmToVc = 8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Request<T> {
    size: u32, // size in bytes
    code: u32, // request code (0)
    tags: T,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Response<T> {
    size: u32, // size in bytes
    code: u32, // response code
    tags: T,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Tag<T> {
    tag_id0: TagId,
    tag_buffer_size0: u32,
    tag_code0: u32,
    body: T,
    end_tag: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
union Message<T: Copy, U: Copy> {
    request: Request<T>,
    response: Response<U>,
}

type MessageWithTags<T, U> = Message<Tag<T>, Tag<U>>;

fn request<T, U>(code: u32, tags: &Tag<T>) -> U
where
    T: Copy,
    U: Copy,
{
    let size = size_of::<Message<T, U>>() as u32;
    let node = LockNode::new();
    MAILBOX
        .lock(&node)
        .as_mut()
        .map(|mb| {
            // SAFETY: req_buffer_va names the mailbox's own mapped,
            // cache-aligned request page (allocated at mailbox init);
            // the lock is held (above), so the message construction is
            // exclusive.  Volatile zeroing + writes are the MMIO mailbox
            // discipline (the named MMIO-volatility floor).
            let msg = unsafe {
                let page_va_ptr = mb.req_buffer_va.start() as u64 as *mut MessageWithTags<T, U>;
                core::intrinsics::volatile_set_memory(page_va_ptr, 0, 1);
                let msg = NonNull::new_unchecked(page_va_ptr).as_mut();
                msg.request.size = size;
                msg.request.code = code;
                msg.request.tags = *tags;
                msg
            };

            mb.request();
            // SAFETY: mb.request() round-tripped the mailbox (the response
            // landed in the same page); the tags body is read from the
            // valid response.  T/U are Copy PODs by the signature.
            unsafe { msg.response.tags.body }
        })
        .expect("mailbox not initialised")
}

// https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface#tags-arm-to-vc
#[repr(u32)]
#[derive(Debug, Clone, Copy)]
enum TagId {
    GetFirmwareRevision = 0x0000_0001,
    GetBoardModel = 0x0001_0001,
    GetBoardRevision = 0x0001_0002,
    GetBoardMacAddress = 0x0001_0003,
    GetBoardSerial = 0x0001_0004,
    SetClockRate = 0x0003_8002,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct SetClockRateRequest {
    clock_id: u32,
    rate_hz: u32,
    skip_setting_turbo: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct SetClockRateResponse {
    clock_id: u32,
    rate_hz: u32,
}

pub fn set_clock_rate(clock_id: u32, rate_hz: u32, skip_setting_turbo: u32) {
    let tags = Tag::<SetClockRateRequest> {
        tag_id0: TagId::SetClockRate,
        tag_buffer_size0: 12,
        tag_code0: 0,
        body: SetClockRateRequest { clock_id, rate_hz, skip_setting_turbo },
        end_tag: 0,
    };
    let _: SetClockRateResponse = request(0, &tags);
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct EmptyRequest {}

pub fn get_firmware_revision() -> u32 {
    let tags = Tag::<EmptyRequest> {
        tag_id0: TagId::GetFirmwareRevision,
        tag_buffer_size0: 4,
        tag_code0: 0,
        body: EmptyRequest {},
        end_tag: 0,
    };
    request::<_, u32>(0, &tags)
}

pub fn get_board_model() -> u32 {
    let tags = Tag::<EmptyRequest> {
        tag_id0: TagId::GetBoardModel,
        tag_buffer_size0: 4,
        tag_code0: 0,
        body: EmptyRequest {},
        end_tag: 0,
    };
    request::<_, u32>(0, &tags)
}

pub fn get_board_revision() -> u32 {
    let tags = Tag::<EmptyRequest> {
        tag_id0: TagId::GetBoardRevision,
        tag_buffer_size0: 4,
        tag_code0: 0,
        body: EmptyRequest {},
        end_tag: 0,
    };
    request::<_, u32>(0, &tags)
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MacAddress {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub f: u8,
}

pub fn get_board_macaddr() -> MacAddress {
    let tags = Tag::<EmptyRequest> {
        tag_id0: TagId::GetBoardMacAddress,
        tag_buffer_size0: 6,
        tag_code0: 0,
        body: EmptyRequest {},
        end_tag: 0,
    };
    request::<_, MacAddress>(0, &tags)
}

pub fn get_board_serial() -> u64 {
    let tags = Tag::<EmptyRequest> {
        tag_id0: TagId::GetBoardSerial,
        tag_buffer_size0: 8,
        tag_code0: 0,
        body: EmptyRequest {},
        end_tag: 0,
    };
    // FIXME: Treating this a `u64` gets us a memory address. Pointer fun ahead.
    // Wrapping in a struct holding a single u64 doesn't work either.
    let res: [u32; 2] = request(0, &tags);
    ((res[0] as u64) << 32) | res[1] as u64
}

/// Round-trip a pre-encoded VideoCore property tag buffer through channel 8.
#[allow(dead_code)]
pub fn raw_property_call(words: &mut [u32]) -> Result<()> {
    let byte_len = core::mem::size_of_val(words);
    if byte_len == 0 || byte_len > vm::PageSize::Page4K.size() {
        return Err("mailbox: property buffer out of range");
    }
    let node = LockNode::new();
    let mut guard = MAILBOX.lock(&node);
    let mb = guard.as_mut().ok_or("mailbox: not initialised")?;
    let page_va = mb.req_buffer_va.start() as *mut u32;
    for (idx, &w) in words.iter().enumerate() {
        // SAFETY: page_va points to the mailbox's 4 KiB mapped device page
        // and byte_len <= 4096 was verified above; MAILBOX lock guarantees
        // exclusive access for the full round-trip.
        unsafe { core::ptr::write_volatile(page_va.add(idx), w) };
    }
    mb.request();
    for (idx, slot) in words.iter_mut().enumerate() {
        // SAFETY: VideoCore wrote the response back into the same 4 KiB page
        // before mb.request() returned; idx < words.len() stays within bounds.
        *slot = unsafe { core::ptr::read_volatile(page_va.add(idx)) };
    }
    Ok(())
}
