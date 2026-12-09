#![no_main]

use libfuzzer_sys::fuzz_target;
use tears_protocol::{read_frame, PacketLimits};

fuzz_target!(|data: &[u8]| {
    let _ = read_frame(data, PacketLimits::default());
});
