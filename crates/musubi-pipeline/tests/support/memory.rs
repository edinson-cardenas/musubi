//! Asignador que cuenta lo que reserva el proceso. Solo lo incluyen las pruebas de memoria,
//! cada una sola en su ejecutable: el contador es de todo el proceso.
//!
//! El único código `unsafe` es este asignador, que delega en el del sistema.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;

pub static CURRENT: AtomicUsize = AtomicUsize::new(0);
pub static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    PEAK.fetch_max(CURRENT.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}

// SAFETY: cada llamada se delega sin cambios en `System`, que cumple el
// contrato; los contadores son atómicos y no reservan memoria.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Mientras copia conviven el búfer antiguo y el nuevo.
        grow(size);
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;
