#![no_main]

libfuzzer_sys::fuzz_target!(|input: (String, Vec<(String, String)>)| {
    asterisk_manager::fuzzing::outgoing_action(input.0, input.1)
});
