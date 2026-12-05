//! Requested live SDK heap bytes on this test thread. Simulated flash payloads
//! live outside this accounting just as they live outside internal RAM on a board.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

#[derive(Clone, Copy, Default)]
struct Meter {
    enabled: bool,
    medium: bool,
    live: isize,
    peak: isize,
    largest: usize,
}
thread_local! {
    static METER: Cell<Meter> = const { Cell::new(Meter {
        enabled: false,
        medium: false,
        live: 0,
        peak: 0,
        largest: 0,
    }) };
}
struct Allocator;
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn account(new: usize, old: usize) {
    let _ = METER.try_with(|meter| {
        let mut m = meter.get();
        if m.enabled && !m.medium {
            m.largest = m.largest.max(new);
            m.live += new as isize;
            m.peak = m.peak.max(m.live);
            m.live -= old as isize;
            meter.set(m);
        }
    });
}

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            account(layout.size(), 0);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        account(0, layout.size());
        unsafe {
            System.dealloc(p, layout);
        }
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, layout, new) };
        if !q.is_null() {
            account(new, layout.size());
        }
        q
    }
}

pub struct ExternalMedium(bool);
impl ExternalMedium {
    pub fn enter() -> Self {
        METER.with(|meter| {
            let mut m = meter.get();
            let old = m.medium;
            m.medium = true;
            meter.set(m);
            Self(old)
        })
    }
}
impl Drop for ExternalMedium {
    fn drop(&mut self) {
        METER.with(|meter| {
            let mut m = meter.get();
            m.medium = self.0;
            meter.set(m);
        });
    }
}

pub fn measure<T>(run: impl FnOnce() -> T) -> (T, usize, usize) {
    METER.with(|meter| {
        meter.set(Meter {
            enabled: true,
            ..Meter::default()
        })
    });
    let output = run();
    let m = METER.with(|meter| meter.replace(Meter::default()));
    (output, m.peak as usize, m.largest)
}
