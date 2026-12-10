//! Salida de audio para el monitoreo: lo que se quiere escuchar (una
//! capturadora, el micro…) suena por la salida del sistema (los auriculares)
//! sin pasar por la emisión. Reproduce estéreo `f32` entrelazado con una
//! `AudioQueue` que sigue a la salida predeterminada de macOS.

use objc2_audio_toolbox::{
    AudioQueueAllocateBuffer, AudioQueueBufferRef, AudioQueueDispose, AudioQueueEnqueueBuffer, AudioQueueNewOutput,
    AudioQueueRef, AudioQueueStart, AudioQueueStop,
};
use objc2_core_audio_types::{AudioStreamBasicDescription, kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

const CHANNELS: usize = 2;
/// Fotogramas de cada búfer de la cola (≈ 10 ms a 48 kHz).
const QUEUE_FRAMES: usize = 512;
/// Búferes en la cola: uno sonando y los demás esperando.
const QUEUE_BUFFERS: usize = 3;

/// Cola de muestras entre el mezclador (que entrega bloques) y la salida (que
/// pide búferes más pequeños). Acota el retraso: si se acumula de más (los
/// relojes de ambos no van exactos) se descarta lo más viejo, y si se vacía se
/// espera a tener un colchón antes de volver a sonar.
struct Ring {
    samples: VecDeque<[f32; CHANNELS]>,
    primed: bool,
    /// Colchón con el que (re)empieza a sonar.
    prime: usize,
    /// Por encima de esto se recorta hasta `trim_to`.
    max: usize,
    trim_to: usize,
}

impl Ring {
    fn new(block_frames: usize) -> Self {
        let block = block_frames.max(QUEUE_FRAMES);
        Self { samples: VecDeque::new(), primed: false, prime: block + block / 2, max: block * 4, trim_to: block * 2 }
    }

    fn push(&mut self, interleaved: &[f32]) {
        let (frames, _) = interleaved.as_chunks::<CHANNELS>();
        self.samples.extend(frames.iter().copied());
        if self.samples.len() > self.max {
            let excess = self.samples.len() - self.trim_to;
            self.samples.drain(..excess);
        }
    }

    fn pull(&mut self, out: &mut [[f32; CHANNELS]]) {
        if !self.primed {
            if self.samples.len() < self.prime {
                out.fill([0.0; CHANNELS]);
                return;
            }
            self.primed = true;
        }
        let n = out.len().min(self.samples.len());
        for (dst, src) in out.iter_mut().zip(self.samples.drain(..n)) {
            *dst = src;
        }
        if n < out.len() {
            out[n..].fill([0.0; CHANNELS]);
            self.primed = false;
        }
    }
}

struct Shared {
    ring: Mutex<Ring>,
}

/// Reproduce audio por la salida predeterminada mientras existe.
pub struct AudioOutput {
    queue: NonNull<c_void>,
    shared: *const Shared,
}

// SAFETY: la cola sólo se usa para pararla y liberarla en `drop` (llamadas que
// AudioToolbox admite desde cualquier hilo); `Shared` es `Sync` (un `Mutex`).
unsafe impl Send for AudioOutput {}
// SAFETY: ver arriba; `push` sólo toca el `Mutex`.
unsafe impl Sync for AudioOutput {}

/// Rellena un búfer de la cola con lo que haya y lo vuelve a encolar.
unsafe extern "C-unwind" fn fill(user: *mut c_void, queue: AudioQueueRef, buffer: AudioQueueBufferRef) {
    // SAFETY: `user` es el `Shared` que vive hasta después de `AudioQueueDispose`
    // (ver `Drop`), y AudioToolbox pasa un búfer válido de esta cola.
    unsafe {
        let shared = &*(user as *const Shared);
        let buffer = &mut *buffer;
        let frames = buffer.mAudioDataBytesCapacity as usize / (CHANNELS * 4);
        let out = std::slice::from_raw_parts_mut(buffer.mAudioData.as_ptr().cast::<[f32; CHANNELS]>(), frames);
        match shared.ring.lock() {
            Ok(mut ring) => ring.pull(out),
            Err(_) => out.fill([0.0; CHANNELS]),
        }
        buffer.mAudioDataByteSize = (frames * CHANNELS * 4) as u32;
        AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null());
    }
}

impl AudioOutput {
    /// Abre la salida a `sample_rate` Hz. `block_frames`: tamaño de los bloques
    /// que llegarán por `push` (marca el colchón y el retraso máximo).
    pub fn start(sample_rate: u32, block_frames: usize) -> Option<Self> {
        let bytes_per_frame = (CHANNELS * 4) as u32;
        let format = AudioStreamBasicDescription {
            mSampleRate: f64::from(sample_rate),
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: bytes_per_frame,
            mFramesPerPacket: 1,
            mBytesPerFrame: bytes_per_frame,
            mChannelsPerFrame: CHANNELS as u32,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let shared = Arc::into_raw(Arc::new(Shared { ring: Mutex::new(Ring::new(block_frames)) }));
        let mut queue: AudioQueueRef = std::ptr::null_mut();
        // SAFETY: formato y salida son locales válidos; `shared` vive hasta que
        // la cola se libera (en `Drop` o aquí si algo falla). Sin run loop: la
        // cola llama a `fill` desde su propio hilo.
        let status = unsafe {
            AudioQueueNewOutput(
                NonNull::from(&format),
                Some(fill),
                shared as *mut c_void,
                None,
                None,
                0,
                NonNull::from(&mut queue),
            )
        };
        let Some(handle) = NonNull::new(queue.cast::<c_void>()).filter(|_| status == 0) else {
            log::warn!("Monitoreo: no se pudo abrir la salida de audio ({status})");
            // SAFETY: la cola no se creó: nadie más tiene `shared`.
            drop(unsafe { Arc::from_raw(shared) });
            return None;
        };
        let output = Self { queue: handle, shared };
        // SAFETY: la cola es válida; cada búfer se rellena (de silencio) y se encola.
        unsafe {
            for _ in 0..QUEUE_BUFFERS {
                let mut buffer: AudioQueueBufferRef = std::ptr::null_mut();
                let size = (QUEUE_FRAMES * CHANNELS * 4) as u32;
                if AudioQueueAllocateBuffer(queue, size, NonNull::from(&mut buffer)) != 0 || buffer.is_null() {
                    log::warn!("Monitoreo: no se pudo reservar el búfer de salida");
                    return None;
                }
                fill(shared as *mut c_void, queue, buffer);
            }
            let status = AudioQueueStart(queue, std::ptr::null());
            if status != 0 {
                log::warn!("Monitoreo: no se pudo arrancar la salida de audio ({status})");
                return None;
            }
        }
        log::info!("Monitoreo de audio activado");
        Some(output)
    }

    /// Añade estéreo entrelazado a lo que va a sonar.
    pub fn push(&self, interleaved: &[f32]) {
        // SAFETY: `shared` vive mientras `self` (se libera en `Drop`).
        let shared = unsafe { &*self.shared };
        if let Ok(mut ring) = shared.ring.lock() {
            ring.push(interleaved);
        }
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        let queue: AudioQueueRef = self.queue.as_ptr().cast();
        // SAFETY: la cola es válida y no se vuelve a usar. Parada y liberación
        // inmediatas: al volver ya no se llama a `fill`, así que `shared` se puede soltar.
        unsafe {
            AudioQueueStop(queue, true);
            AudioQueueDispose(queue, true);
            drop(Arc::from_raw(self.shared));
        }
        log::info!("Monitoreo de audio desactivado");
    }
}

#[cfg(test)]
mod tests {
    use super::Ring;

    #[test]
    fn ring_waits_for_a_cushion_and_bounds_the_delay() {
        let mut ring = Ring::new(1024);
        let mut out = [[1.0f32; 2]; 512];
        ring.push(&[0.5; 2 * 1024]);
        ring.pull(&mut out);
        assert!(out.iter().all(|f| *f == [0.0, 0.0]), "sin colchón, silencio");
        ring.push(&[0.5; 2 * 1024]);
        ring.pull(&mut out);
        assert!(out.iter().all(|f| *f == [0.5, 0.5]));
        // Se acumula de más: se recorta al doble de un bloque.
        ring.push(&[0.25; 2 * 1024 * 5]);
        assert_eq!(ring.samples.len(), 2048);
    }
}
