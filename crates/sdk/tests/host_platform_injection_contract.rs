#[test]
fn arbitrary_platform_injection_cannot_bypass_scoped_store_routing() {
    for builder in [
        include_str!("../src/runtime/operator_surface_helpers.rs"),
        include_str!("../src/runtime/esp_compact/mod.rs"),
    ] {
        assert!(!builder.contains("pub fn platform("));
        assert!(!builder.contains("pub fn store_platform("));
        assert!(builder.contains("pub fn store(mut self, handle: MemoryStoreHandle)"));
    }
}
