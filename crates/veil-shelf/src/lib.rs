//! Windows OLE Drag & Drop file shelf (`IDropTarget` + `CF_HDROP` drop-in and
//! `IDataObject` + `IEnumFORMATETC` + `IDropSource` + `DoDragDrop` drag-out).
//!
//! Communicates exclusively with `veil-core` via [`veil_core::IslandEvent`]
//! and [`veil_core::ShelfItem`]; never depends directly on `veil-win32` or
//! `veil-smtc`.

pub mod drag_out;
pub mod drop_target;
pub mod dropfiles;
pub mod error;
#[forbid(unsafe_code)]
pub mod lan_share;
pub mod ole;

pub use drag_out::{start_drag_out, start_drag_out_with_flag, DragOutGuard, DragOutOutcome};
pub use drop_target::{
    register_drop_target, register_drop_target_with_counter, register_drop_target_with_flag,
    DropTargetRegistration,
};
pub use dropfiles::{decode_dropfiles_bytes, encode_dropfiles_bytes, encode_utf16_path_list};
pub use error::ShelfError;
pub use lan_share::{detect_local_ipv4, LanShareError, LanShareServer};
pub use ole::OleStaGuard;
