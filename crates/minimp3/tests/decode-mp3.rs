#[cfg(feature = "std")]
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::{thread, time::Duration};

use minimp3::{Decoder, Error, Frame};

/// A reader that yields data in irregular chunk sizes to simulate streaming.
struct ChunkyCursor {
    inner: Cursor<&'static [u8]>,
    chunk_sizes: &'static [usize],
    i: usize,
}

impl ChunkyCursor {
    fn new(buf: &'static [u8], chunk_sizes: &'static [usize]) -> Self {
        Self {
            inner: Cursor::new(buf),
            chunk_sizes,
            i: 0,
        }
    }
}

impl Read for ChunkyCursor {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let n = self.chunk_sizes[self.i % self.chunk_sizes.len()].min(out.len());
        self.i += 1;
        let pos = self.inner.position() as usize;
        let src = self.inner.get_ref();
        if pos >= src.len() {
            return Ok(0);
        }
        let take = n.min(src.len() - pos);
        out[..take].copy_from_slice(&src[pos..pos + take]);
        self.inner.set_position((pos + take) as u64);
        Ok(take)
    }
}

#[test]
#[cfg(feature = "std")]
fn decode_test_mp3() {
    let file = include_bytes!("../../../res/test.mp3");
    let file = Cursor::new(file);

    let mut decoder = Decoder::new(file);

    let sample_count_expected = 120960;
    let mut sample_count_actual = 0;
    loop {
        match decoder.next_frame() {
            Ok(Frame {
                data,
                sample_rate,
                channels,
                ..
            }) => {
                assert_eq!(sample_rate, 44100);
                assert_eq!(channels, 2);

                let samples = data.len() / channels;
                sample_count_actual += samples;
            }
            Err(Error::Eof) => break,
            Err(e) => panic!("{:?}", e),
        }
    }
    assert_eq!(sample_count_actual, sample_count_expected);
}

#[test]
#[cfg(feature = "std")]
fn decode_streamy_chunks_and_abort_early() {
    static MP3: &[u8] = include_bytes!("../../../res/test.mp3");
    // Vary chunk sizes, including pathological small ones
    let sizes_sets: &[&[usize]] = &[
        &[4096, 4096, 4096],
        &[1, 2, 3, 5, 8, 13, 21, 34],
        &[7, 7, 7, 7, 7, 7, 7, 7],
        &[512, 3, 1024, 9, 2048, 1, 33, 2],
    ];

    for sizes in sizes_sets {
        let reader = ChunkyCursor::new(MP3, sizes);
        let mut dec = Decoder::new(reader);

        let mut frames = 0usize;
        loop {
            match dec.next_frame() {
                Ok(Frame { data, channels, .. }) => {
                    // data length should be multiple of channels (basic invariant)
                    assert_eq!(data.len() % channels, 0);
                    frames += 1;

                    // Simulate abrupt drop after some frames (exercise Drop paths)
                    if frames > 2 && (frames % 11 == 0) {
                        break; // drop(dec) happens here
                    }
                }
                Err(Error::Eof) => break,
                //Err(Error::Skip) => continue,     // acceptable in streaming
                Err(e) => panic!("decoder error: {e:?}"),
            }
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn reopen_seek_and_decode_again() {
    static MP3: &[u8] = include_bytes!("../../../res/test.mp3");
    // A tiny “integration” that exercises create/seek/decode/drop ordering.
    for &offset in &[0u64, 1, 1234, 10_000] {
        let mut cur = Cursor::new(MP3);
        let _ = cur.seek(SeekFrom::Start(offset)); // allow partial starts
        let mut dec = Decoder::new(cur);

        // Decode a couple frames then drop early and reopen
        for _ in 0..3 {
            let _ = dec.next_frame();
        }
        drop(dec);

        // Reopen and decode a couple more frames
        let mut dec2 = Decoder::new(Cursor::new(MP3));
        for _ in 0..5 {
            let _ = dec2.next_frame();
        }

        // Let background cleanups (if any) flush; useful with sanitizers
        thread::sleep(Duration::from_millis(1));
    }
}
