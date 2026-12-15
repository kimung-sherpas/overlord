//! Lavish as Overlord's hidden backend: the artifacts agents publish (`store`), the pinned lavish-axi that serves them on
//! demand (`runtime`, started through `tools`, its status in `status`), the one place that knows lavish's routes, tags and
//! messages (`adapter`), the capabilities that let the user's web session read an artifact's content (`capability`, `proxy`)
//! and what publishing, framing and ending do (`service`). `waiting` says which open artifacts wait on the user.

pub mod adapter;
pub mod archive;
pub mod capability;
pub mod clean;
pub mod proxy;
pub mod runtime;
pub mod service;
pub mod shows;
pub mod status;
pub mod store;
pub mod tools;
pub mod waiting;
pub mod watch;
pub mod wrapper;

pub use runtime::Lavish;
