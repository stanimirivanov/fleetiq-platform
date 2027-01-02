wit_bindgen::generate!({
    path: "../../crates/protocol-wasm/wit/record",
    world: "record-v1"
});
use super::Package;
export!(Package);
