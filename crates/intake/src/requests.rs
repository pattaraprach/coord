mod suggestions;
pub(crate) use capture::sync;
pub(crate) use suggestions::suggest;
pub(crate) use view::{owner_board, pending_ids};
mod capture;
mod dispositions;
mod resolve;
mod review;
mod scope;
mod view;
pub(crate) use review::review;
pub(crate) use scope::{Scope, scope};

pub(crate) use capture::{CapturePermit, capture};
pub(crate) use resolve::resolve;
pub(crate) use view::{empty_inbox, inbox, inspect};
