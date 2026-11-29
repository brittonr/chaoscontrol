// This is the SpaceWasm allocator, not Rust's process-global allocator. Account for
// both producer allocation interfaces, including temporary storage during realloc.
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DENIALS: AtomicUsize = AtomicUsize::new(0);
static SYSTEM_FAILURES: AtomicUsize = AtomicUsize::new(0);
static ALLOCATION_LIMIT: AtomicUsize = AtomicUsize::new(MAXIMUM_ALLOCATION_BYTES);

fn reserve(bytes: usize) -> Result<(), AllocError> {
    let mut current = LIVE.load(Ordering::SeqCst);
    loop {
        let Some(next) = current.checked_add(bytes).filter(|next| {
            *next <= ALLOCATION_LIMIT.load(Ordering::SeqCst)
        }) else {
            DENIALS.fetch_add(1, Ordering::SeqCst);
            return Err(AllocError::OutOfMemory);
        };
        match LIVE.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(()),
            Err(actual) => current = actual,
        }
    }
}

#[derive(Clone, Copy)]
struct ProbeAllocator;

unsafe impl Allocator for ProbeAllocator {
    unsafe fn alloc(&self, layout: Layout) -> Result<*mut u8, AllocError> {
        reserve(layout.size())?;
        let pointer = unsafe { std::alloc::alloc(layout) };
        if pointer.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
            SYSTEM_FAILURES.fetch_add(1, Ordering::SeqCst);
            Err(AllocError::AllocationFailed)
        } else {
            PEAK.fetch_max(LIVE.load(Ordering::SeqCst), Ordering::SeqCst);
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
            Ok(pointer)
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if !pointer.is_null() {
            unsafe { std::alloc::dealloc(pointer, layout) };
            LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        }
    }

    fn memory_statistics(&self) -> MemoryStatistics {
        MemoryStatistics {
            // The admitted cap is less than i32::MAX; no truncation or invented zero.
            total_bytes: LIVE.load(Ordering::SeqCst) as i32,
            pad_bytes: 0,
        }
    }
}

impl WasmMemoryAllocator for ProbeAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        if layout.size() == 0 {
            return NonNull::new(layout.align() as *mut u8).ok_or(AllocError::AllocationFailed);
        }
        NonNull::new(unsafe { Allocator::alloc(self, layout)? })
            .ok_or(AllocError::AllocationFailed)
    }

    fn reallocate(
        &self,
        pointer: NonNull<u8>,
        old_layout: Layout,
        layout: Layout,
    ) -> Result<NonNull<u8>, AllocError> {
        // Allocate-copy-free handles alignment changes and counts the actual
        // simultaneous old/new storage. Failure leaves the original intact.
        let new = self.allocate(layout)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                pointer.as_ptr(), new.as_ptr(), old_layout.size().min(layout.size()),
            );
        }
        self.deallocate(pointer, old_layout);
        Ok(new)
    }

    fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        if layout.size() != 0 {
            unsafe { Allocator::dealloc(self, pointer.as_ptr(), layout) };
        }
    }
}

spacewasm::global_allocator!(ProbeAllocator, ProbeAllocator);
