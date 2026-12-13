//! Plumo's platform-independent core.
//!
//! Everything that does not draw pixels lives here: the vault (notes on disk),
//! Markdown helpers and, later, themes, the plugin host and sync. Front ends
//! only render: the GPUI desktop app links this crate directly, the Flutter
//! mobile app will reach it through `plumo-ffi`.

pub mod ai;
pub mod blocks;
pub mod crypto;
pub mod edit;
pub mod local_vault;
pub mod net;
pub mod outline;
pub mod pairing;
pub mod paths;
pub mod plugin;
pub mod sync;
pub mod theme;
pub mod vault;
pub mod wordcount;
