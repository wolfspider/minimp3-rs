// fuzz/fuzz_targets/decoder.rs
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use minimp3::{Decoder, Frame, Error};

fuzz_target!(|data: &[u8]| {
    // Fast exit for silly-short inputs
    if data.len() < 4 { return; }

    // Try a few “entry points” to vary state.
    // 1) straight decode
    {
        let mut dec = Decoder::new(Cursor::new(data));
        let _ = dec.next_frame();                // single step
        let _ = dec.next_frame();                // a couple frames
    }

    // 2) decode until a handful of frames or error.
    {
        let mut dec = Decoder::new(Cursor::new(data));
        let mut n = 0;
        loop {
            match dec.next_frame() {
                Ok(Frame { data, channels, .. }) => {
                    if channels != 0 { assert_eq!(data.len() % channels, 0); }
                    n += 1;
                    if n > 8 { break; }          // keep it quick for throughput
                }
                //Err(Error::Skip) => continue,
                Err(_) => break,
            }
        }
    }

    // 3) “drop early and reopen” pattern exercises free+reinit
    {
        let mut dec = Decoder::new(Cursor::new(data));
        let _ = dec.next_frame();
        drop(dec);
        let mut dec2 = Decoder::new(Cursor::new(data));
        let _ = dec2.next_frame();
    }
});
