#![no_main]

use libfuzzer_sys::fuzz_target;
use monoharness_protocol::{
    CURRENT_PROTOCOL_VERSION, PerceptEmitParams, Waist2Headers, Waist2Request, Waist2Response,
};

fuzz_target!(|data: &[u8]| {
    // 1. Arbitrary JSON-RPC request/response frames must never panic on decode.
    if let Ok(req) = serde_json::from_slice::<Waist2Request<serde_json::Value>>(data) {
        let _ = serde_json::to_vec(&req);
    }
    if let Ok(resp) = serde_json::from_slice::<Waist2Response<serde_json::Value>>(data) {
        let _ = serde_json::to_vec(&resp);
    }

    // 2. Waist-2 headers version validation must never panic.
    if let Ok(headers) = serde_json::from_slice::<Waist2Headers>(data) {
        let _ = headers.validate_version(CURRENT_PROTOCOL_VERSION);
    }

    // 3. PerceptEmitParams decode + into_percept validation must never panic.
    if let Ok(params) = serde_json::from_slice::<PerceptEmitParams>(data) {
        let _ = params.into_percept(CURRENT_PROTOCOL_VERSION);
    }
});
