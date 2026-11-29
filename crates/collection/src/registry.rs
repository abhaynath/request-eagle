mod catalog;
mod creation;
mod importing;
mod linking;
mod mutations;

pub use catalog::{CollectionRegistry, SkippedPath};
pub(crate) use catalog::{ENVIRONMENT_FILE_NAME, is_hidden};
pub use importing::{ImportedCollection, ImportedItem};
pub use linking::{LINKS_FILE_NAME, LinkedFolder, LoadedFrom};
pub use mutations::{CollectionEditError, MovePlacement};

#[cfg(test)]
mod creation_tests;
#[cfg(test)]
mod importing_tests;
#[cfg(test)]
mod linking_tests;
#[cfg(test)]
mod movement_tests;
#[cfg(test)]
mod mutation_tests;
#[cfg(test)]
mod tests;
