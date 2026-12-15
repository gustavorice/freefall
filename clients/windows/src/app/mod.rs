//! The app (`freefall-app`): the parts that are not windows, so they build
//! and test on any OS. The Drop by the pointer, push to talk and the tray
//! are in [`crate::win::ui`].

pub mod brain;
pub mod drop;
pub mod settings;
pub mod text;
pub mod voice;
pub mod worker;
