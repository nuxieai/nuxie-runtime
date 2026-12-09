//! `nux-engine`: Data-Oriented Design (DOD) command-tree runtime core.
//!
//! Single-source-of-truth SoA tables with generational 32-bit node handles,
//! O(1) tree splices, zero-alloc streaming `NXCB` command decoding, and zero
//! dependency on `mechanical_port`.

pub mod draw_order;
pub mod id;
pub mod layout;
pub mod media;
pub mod motion;
pub mod nxcb;
pub mod scene;
pub mod shape;
pub mod text;
pub mod transform;
pub mod tree;

pub use draw_order::{DrawOp, DrawOrder, DrawStats};
pub use id::{
    BoxId, CommandId, ImageId, NodeId, NodeIdx, ObjectRef, PaintId, PathId, ShapeId, StackingCtxId,
    TextId, TextRunId, TextStyleId,
};
pub use layout::{LayoutRect, LayoutSolveStats, LayoutTable};
pub use media::{ImageFit, MediaTable};
pub use motion::{
    InterpolatorDef, LoopMode, MotionAdvanceStats, MotionPart, MotionTable, MotionValue,
    PropertyWrite, SpringTransition,
};
pub use nxcb::{
    BorrowedValue, CommandIter, CommandRecord, CommandStream, DecodeError, DecodeProblem,
    NxcbBuilder, SCHEMA_DIGEST, TargetSlice,
};
pub use scene::{
    AdvanceStats, ApplyError, BatchError, BatchProblem, BatchReceipt, FrameDrawStats, Scene,
};
pub use shape::{PaintKind, PaintOwner, PathKind, ShapeRebuildStats, ShapeTable};
pub use text::{TextRebuildStats, TextTable};
pub use transform::TransformTable;
pub use tree::{ChildIter, DirtyBits, NodeFlags, NodeKind, TreeTable};
