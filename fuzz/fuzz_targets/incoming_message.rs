#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| asterisk_manager::fuzzing::incoming_message(data));
