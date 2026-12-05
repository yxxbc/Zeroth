//! Return free heap pages to the OS.
//!
//! A large transient allocation — a 10,000-turn rollout parsed and rendered in
//! one pass, a 12-megapixel screenshot decoded — is freed after the first
//! frame, but the allocator keeps the pages resident. On macOS `vmmap` showed
//! **57 MB of `Malloc Large (empty)`** after a 10,000-turn resume; the live
//! heap was ~12 MB (`docs/ops/performance.md`). The rival's `lm-heap` solves
//! the same problem the same way, and this crate is the same exception to the
//! workspace's `unsafe_code = "forbid"`: two libc calls, no data structures.
//!
//! Call [`trim`] after a known-large transient (the first frame of a resumed
//! session). It is a heap walk, so never call it on a frame path.

/// Give the allocator's free pages back to the OS. Returns the bytes the
/// platform says it relieved (0 when unsupported or nothing was free).
#[must_use]
pub fn trim() -> usize {
    imp::trim()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    #[allow(unsafe_code, reason = "declaring the macOS allocator symbol")]
    unsafe extern "C" {
        /// `malloc_zone_pressure_relief(NULL, 0)` asks every zone to release
        /// whatever it can; the return is the number of bytes relieved.
        fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    }

    pub(super) fn trim() -> usize {
        // SAFETY: the null zone means "all zones"; the goal 0 means "release
        // whatever you can". The function only walks the allocator's own free
        // lists and returns a byte count; it does not touch caller memory.
        #[allow(unsafe_code, reason = "the one macOS allocator call, see above")]
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0)
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod imp {
    #[allow(unsafe_code, reason = "declaring the glibc allocator symbol")]
    unsafe extern "C" {
        /// `malloc_trim(0)` returns free pages at the top of every arena.
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }

    pub(super) fn trim() -> usize {
        // SAFETY: `malloc_trim` only releases the allocator's own free pages;
        // it does not touch live allocations. glibc takes its own lock.
        #[allow(unsafe_code, reason = "the one glibc allocator call, see above")]
        let released = unsafe { malloc_trim(0) };
        usize::from(released != 0)
    }
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
mod imp {
    pub(super) fn trim() -> usize {
        0
    }
}
