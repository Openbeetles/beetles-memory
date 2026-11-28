use bm_core::{Error, Result};

pub(super) fn validate_thick_plane_decoder(
    _decoder_kind: super::StoreJsonDecoderKind,
    _key: &str,
    _value: &serde_json::Value,
    invalid: impl Fn(String) -> Error + Copy,
) -> Result<()> {
    Err(invalid("unsupported_plane_on_esp".to_string()))
}
