//! Target-scoped Cargo feature bridge for Windows ONNX Runtime linking modes.
//!
//! Keeps `ort` dynamic (`load-dynamic`) for CPU-only Windows portable/CLI/ARM64
//! builds while switching Windows `webgpu` builds to `pyke.io` static linking
//! (`download-binaries` + `copy-dylibs`), without affecting Linux or macOS.
