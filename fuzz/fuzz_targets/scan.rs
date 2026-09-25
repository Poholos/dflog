#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let scan = dflog::scan(data);
    assert_eq!(scan.index.offsets.len(), scan.index.types.len());
});
