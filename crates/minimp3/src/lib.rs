//! # minimp3
//! Rust bindings with a high-level wrapper for the [minimp3]
//! C library.
//!
//! The build process statically links all C code into the Rust library. There
//! is no need for consumers to provide a library file of minimp3.
//!
//! ## Tokio
//!
//! By enabling the feature flag `async_tokio` you can decode frames using async
//! IO and tokio.
//!
//! [See the README for example usages.](https://github.com/germangb/minimp3-rs/blob/master/examples/example_tokio.rs)
//!
//! [minimp3]: https://github.com/lieff/minimp3

#![deny(
    clippy::all,
    clippy::cargo,
    clippy::nursery,
    clippy::must_use_candidate,
    // clippy::restriction,
    // clippy::pedantic
)]
// now allow a few rules which are denied by the above statement
// --> they are ridiculous and not necessary
#![allow(
    clippy::suboptimal_flops,
    clippy::redundant_pub_crate,
    clippy::fallible_impl_from
)]
#![deny(missing_debug_implementations)]
#![deny(rustdoc::all)]
#![no_std]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub use error::Error;

pub use minimp3_sys as ffi;

use alloc::{boxed::Box, vec::Vec};
use core::mem;

#[cfg(feature = "std")]
use std::io::{self, Read};
use std::vec;
use zeroize::{Zeroize, Zeroizing};
pub mod synchro_ring;
use crate::synchro_ring::SecureRing;

mod error;

/// Maximum number of samples present in a MP3 frame.
pub const MAX_SAMPLES_PER_FRAME: usize = ffi::MINIMP3_MAX_SAMPLES_PER_FRAME as usize;

const BUFFER_SIZE: usize = MAX_SAMPLES_PER_FRAME * 15;
const REFILL_TRIGGER: usize = MAX_SAMPLES_PER_FRAME * 8;

/// A MP3 decoder which consumes a reader and produces [`Frame`]s.
#[derive(Debug)]
pub struct Decoder<R> {
    reader: R,
    buffer: SecureRing,
    linear_head: Zeroizing<Vec<u8>>,
    decoder: Box<ffi::mp3dec_t>,
}

#[repr(transparent)]
#[derive(Debug)]
pub struct FrameInfo(pub ffi::mp3dec_frame_info_t);

impl FrameInfo {
    #[inline]
    pub fn zeroed() -> Self {
        // minimp3 expects zero-initialized memory
        Self(unsafe { mem::zeroed() })
    }

    #[inline]
    pub fn as_mut_ptr(&mut self) -> *mut ffi::mp3dec_frame_info_t {
        &mut self.0
    }

    #[inline]
    pub fn inner(&self) -> &ffi::mp3dec_frame_info_t {
        &self.0
    }
}

impl Drop for FrameInfo {
    fn drop(&mut self) {
        // Securely wipe the bytes of the frame-info on scope exit.
        let p = self as *mut FrameInfo as *mut u8;
        let n = mem::size_of::<FrameInfo>();
        if n != 0 {
            unsafe {
                std::slice::from_raw_parts_mut(p, n).zeroize();
            }
        }
    }
}

// Explicitly impl [Send] for [Decoder]s. This isn't a great idea and should
// probably be removed in the future. The only reason it's here is that
// [SliceDeque] doesn't implement [Send] (since it uses raw pointers
// internally), even though it's safe to send it across thread boundaries.
unsafe impl<R: Send> Send for Decoder<R> {}

/// A MP3 frame, owning the decoded audio of that frame.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The decoded audio held by this frame. Channels are interleaved.
    pub data: Vec<i16>,
    /// This frame's sample rate in hertz.
    pub sample_rate: i32,
    /// The number of channels in this frame.
    pub channels: usize,
    /// MPEG layer used by this file.
    pub layer: usize,
    /// Current bitrate as of this frame, in kb/s.
    pub bitrate: i32,
}

impl<R> Decoder<R> {
    /// Creates a new decoder, consuming the `reader`.
    pub fn new(reader: R) -> Self {
        let mut minidec = unsafe { Box::new(mem::zeroed()) };
        unsafe { ffi::mp3dec_init(&mut *minidec) }

        Self {
            reader,
            buffer: SecureRing::with_capacity(BUFFER_SIZE),
            linear_head: Zeroizing::new(vec![0u8; BUFFER_SIZE]),
            decoder: minidec,
        }
    }

    /// Return a reference to the underlying reader.
    pub const fn reader(&self) -> &R {
        &self.reader
    }

    /// Return a mutable reference to the underlying reader (reading from it is
    /// not recommended).
    pub const fn reader_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Destroy the decoder and return the inner reader
    pub fn into_inner(self) -> R {
        self.reader
    }

    fn decode_frame(&mut self) -> Result<Frame, Error> {
        // Zero-initialized, securely wiped on drop
        let mut frame_info = FrameInfo::zeroed();

        // Prepare output PCM; minimp3 will fill it
        let mut pcm = Vec::with_capacity(MAX_SAMPLES_PER_FRAME);

        // Prefer zero-copy when the ring head is contiguous; otherwise linearize s1||s2
        let (ptr, len, linearized) = if let Some(head) = self.buffer.contiguous_head() {
            // head is &[] when empty — ptr is valid for len=0
            (head.as_ptr(), head.len(), 0usize)
        } else {
            let (s1, s2) = self.buffer.as_slices();
            let n = s1.len() + s2.len();
            // Copy into reusable scratch (ensure linear_head >= BUFFER_SIZE)
            self.linear_head[..s1.len()].copy_from_slice(s1);
            self.linear_head[s1.len()..n].copy_from_slice(s2);
            (self.linear_head.as_ptr(), n, n) // keep count of copied bytes
        };

        // Decode one frame
        let samples: usize = unsafe {
            ffi::mp3dec_decode_frame(
                &mut *self.decoder,
                ptr,
                len as _,
                pcm.as_mut_ptr(),
                frame_info.as_mut_ptr(), // <-- wrapper hands out the raw pointer
            ) as _
        };

        if samples > 0 {
            unsafe {
                // Use the info reported by minimp3 for the channel count
                pcm.set_len(samples * frame_info.inner().channels as usize);
            }
        }

        // Consume exactly what minimp3 says it used from the front of the ring
        let used = frame_info.inner().frame_bytes as usize;
        let avail = self.buffer.len();
        self.buffer.consume_zeroize(used.min(avail));

        // If we linearized into the scratch buffer, optionally scrub the part actually
        // used
        if linearized != 0 && used != 0 {
            self.linear_head[..used.min(linearized)].zeroize();
        }

        // Build the frame metadata/result
        if samples == 0 {
            if used > 0 {
                Err(Error::SkippedData)
            } else {
                Err(Error::InsufficientData)
            }
        } else {
            Ok(Frame {
                data: pcm,
                sample_rate: frame_info.inner().hz,
                channels: frame_info.inner().channels as usize,
                layer: frame_info.inner().layer as usize,
                bitrate: frame_info.inner().bitrate_kbps,
            })
        }
    }
}

#[cfg(feature = "async_tokio")]
impl<R: tokio::io::AsyncRead + std::marker::Unpin> Decoder<R> {
    /// Reads a new frame from the internal reader. Returns a [`Frame`](Frame)
    /// if one was found, or, otherwise, an `Err` explaining why not.
    pub async fn next_frame_future(&mut self) -> Result<Frame, Error> {
        loop {
            // Keep our buffers full
            let bytes_read = if self.buffer.len() < REFILL_TRIGGER {
                Some(self.refill_future().await?)
            } else {
                None
            };

            match self.decode_frame() {
                Ok(frame) => return Ok(frame),
                // Don't do anything if we didn't have enough data or we skipped data,
                // just let the loop spin around another time.
                Err(Error::InsufficientData) | Err(Error::SkippedData) => {
                    // If there are no more bytes to be read from the file, return EOF
                    if bytes_read == Some(0) {
                        return Err(Error::Eof);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn refill_future(&mut self) -> Result<usize, io::Error> {
        use tokio::io::AsyncReadExt;

        let read_bytes = self.reader.read(&mut self.buffer_refill[..]).await?;
        self.buffer.extend(self.buffer_refill[..read_bytes].iter());

        Ok(read_bytes)
    }
}

// TODO FIXME do something about the code repetition. The only difference is the
//  use of .await after IO reads...

#[cfg(feature = "std")]
impl<R: io::Read> Decoder<R> {
    /// Reads a new frame from the internal reader. Returns a [`Frame`]
    /// if one was found, or, otherwise, an `Err` explaining why not.
    pub fn next_frame(&mut self) -> Result<Frame, Error> {
        loop {
            // Keep our buffers full
            let bytes_read = if self.buffer.len() < REFILL_TRIGGER {
                Some(self.refill()?)
            } else {
                None
            };

            match self.decode_frame() {
                Ok(frame) => return Ok(frame),
                // Don't do anything if we didn't have enough data or we skipped data,
                // just let the loop spin around another time.
                Err(Error::InsufficientData) | Err(Error::SkippedData) => {
                    // If there are no more bytes to be read from the file, return EOF
                    if bytes_read == Some(0) {
                        return Err(Error::Eof);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn refill(&mut self) -> Result<usize, io::Error>
    where
        R: Read,
    {
        let (s1, s2) = self.buffer.free_slices_mut(); // tail regions via one_past_last(..)
        if s1.is_empty() && s2.is_empty() {
            return Ok(0);
        }

        let n1 = self.reader.read(s1)?;
        if n1 < s1.len() || s2.is_empty() {
            self.buffer.did_write(n1);
            return Ok(n1);
        }
        let n2 = self.reader.read(s2)?;
        self.buffer.did_write(n1 + n2);
        Ok(n1 + n2)
    }
}
