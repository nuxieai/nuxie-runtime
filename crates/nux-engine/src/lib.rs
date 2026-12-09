//! `nux-engine`: Data-Oriented Design (DOD) command-tree runtime core.
//!
//! Single-source-of-truth SoA tables with generational 32-bit node handles,
//! O(1) tree splices, zero-alloc streaming `NXCB` command decoding, and zero
//! dependency on `mechanical_port`.

pub mod id;
pub mod layout;
pub mod nxcb;
pub mod scene;
pub mod transform;
pub mod tree;

pub use id::{BoxId, CommandId, NodeId, NodeIdx, ObjectRef, StackingCtxId};
pub use layout::{LayoutRect, LayoutSolveStats, LayoutTable};
pub use nxcb::{
    BorrowedValue, CommandIter, CommandRecord, CommandStream, DecodeError, DecodeProblem,
    NxcbBuilder, SCHEMA_DIGEST, TargetSlice,
};
pub use scene::{AdvanceStats, ApplyError, BatchError, BatchProblem, BatchReceipt, Scene};
pub use transform::TransformTable;
pub use tree::{ChildIter, DirtyBits, NodeFlags, NodeKind, TreeTable};
