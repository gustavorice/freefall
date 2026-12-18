//! The app (`freefall-app`): the parts that are not windows, so they build
//! and test on any OS. The Drop in its corner, push to talk and the tray
//! are in [`crate::win::ui`].

pub mod brain;
pub mod drop;
pub mod settings;
pub mod text;
pub mod update;
pub mod voice;
pub mod worker;
