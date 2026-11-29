//! The flow canvas: blocks connected like Postman Flows, edited with the
//! pointer and the keyboard, and run with the active environment.

mod blocks;
mod canvas;
mod editing;
mod editor;
mod geometry;
mod history;
mod inspector;
mod picker;
mod preview;
mod run;
mod run_log;

#[cfg(test)]
mod blocks_tests;
#[cfg(test)]
mod editing_tests;
#[cfg(test)]
mod geometry_tests;
#[cfg(test)]
mod inspector_tests;
#[cfg(test)]
mod preview_tests;
#[cfg(test)]
mod run_tests;

pub use editor::{
    AddBlock, ArrangeBlocks, CopyBlocks, CreateHttpRequest, DeleteSelection, DuplicateBlocks,
    FlowEditor, PasteBlocks, RedoFlowEdit, SelectAllBlocks, StopFlow, UndoFlowEdit, ZoomIn,
    ZoomOut, ZoomToFit,
};
