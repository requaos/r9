use port::Result;
use port::mem::{PhysRange, VirtRange};

#[cfg(any(test, not(platform = "virt")))]
use crate::pagealloc;
use crate::vm;
use crate::vm::{PhysPageAllocator, VmTraitImpl};

/// Map a device register to device memory
/// TODO Maybe make this a macro and wrap the error reporting?
pub fn map_device_register(
    id: &'static str,
    physrange: PhysRange,
    page_size: vm::PageSize,
) -> Result<VirtRange> {
    let page_physrange = physrange.round(page_size.size());

    let mut physpage_allocator = PhysPageAllocator {};
    let mut vmtrait_impl = VmTraitImpl {};

    if let Ok(vr) = vm::kernel_pagetable().map_phys_range(
        &mut physpage_allocator,
        &mut vmtrait_impl,
        id,
        &page_physrange,
        vm::next_free_device_va_span(page_physrange.size()),
        vm::Entry::rw_device(),
        page_size,
        vm::RootPageTableType::Kernel,
    ) {
        let offset = vr.start() - page_physrange.start().addr() as usize;
        Ok(VirtRange::from_physrange(&physrange, offset))
    } else {
        Err("failed to map device register")
    }
}

/// Map a physical range as Normal Non-Cacheable (Write-Combining), e.g. HDMI framebuffer.
#[allow(dead_code)]
pub fn map_normal_nc(
    id: &'static str,
    physrange: PhysRange,
    page_size: vm::PageSize,
) -> Result<VirtRange> {
    let page_physrange = physrange.round(page_size.size());

    let mut physpage_allocator = PhysPageAllocator {};
    let mut vmtrait_impl = VmTraitImpl {};

    if let Ok(vr) = vm::kernel_pagetable().map_phys_range(
        &mut physpage_allocator,
        &mut vmtrait_impl,
        id,
        &page_physrange,
        vm::next_free_device_va_span(page_physrange.size()),
        vm::Entry::rw_normal_nc(),
        page_size,
        vm::RootPageTableType::Kernel,
    ) {
        let offset = vr.start() - page_physrange.start().addr() as usize;
        Ok(VirtRange::from_physrange(&physrange, offset))
    } else {
        Err("failed to map normal-nc region")
    }
}

/// Map a buffer to device memory
/// TODO Maybe make this a macro and wrap the error reporting?
#[allow(dead_code)]
#[cfg(any(test, not(platform = "virt")))]
pub fn alloc_device_page(
    id: &'static str,
    page_size: vm::PageSize,
) -> Result<(VirtRange, PhysRange)> {
    let page_pa = pagealloc::allocate_physpage().expect("couldn't allocate page");
    let page_physrange = PhysRange::with_pa_len(page_pa, page_size.size());

    let mut physpage_allocator = PhysPageAllocator {};
    let mut vmtrait_impl = VmTraitImpl {};

    if let Ok(vr) = vm::kernel_pagetable().map_phys_range(
        &mut physpage_allocator,
        &mut vmtrait_impl,
        id,
        &page_physrange,
        vm::next_free_device_va_span(page_physrange.size()),
        vm::Entry::rw_device(),
        page_size,
        vm::RootPageTableType::Kernel,
    ) {
        Ok((vr, page_physrange))
    } else {
        Err("failed to map device buffer")
    }
}
