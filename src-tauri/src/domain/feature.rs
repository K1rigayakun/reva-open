//! Feature registry DTOs.
//!
//! The types are the generator output, included verbatim so the runtime cannot drift from
//! `features/feature-registry.v1.schema.json`. To change them, edit the schema and run
//! `python tools/gen_types.py`; never edit or copy the generated file.

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../docs/generated/feature_types.rs"
));
