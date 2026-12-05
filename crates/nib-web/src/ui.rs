//! Embedded static UI (owned by the UI worker: crates/nib-web/assets/**).
pub const INDEX_HTML: &str = include_str!("../assets/index.html");
pub const APP_CSS: &str = include_str!("../assets/app.css");
pub const APP_JS: &str = include_str!("../assets/app.js");
pub const FRAME_MERMAID_HTML: &str = include_str!("../assets/frame/mermaid.html");
pub const FRAME_MERMAID_JS: &str = include_str!("../assets/frame/mermaid.js");
/// mermaid 12.4.1 (MIT), see assets/vendor/THIRD-PARTY.md
pub const MERMAID_JS: &[u8] = include_bytes!("../assets/vendor/mermaid.min.js");
