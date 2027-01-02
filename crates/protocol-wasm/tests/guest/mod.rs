mod core_module;
use wit_component::ComponentEncoder;

pub(super) fn build(package: &str) -> Vec<u8> {
    let module = std::fs::read(core_module::build(package)).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}
