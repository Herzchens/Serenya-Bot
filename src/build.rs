//! Which build this is.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit it was built from, ending in `-dirty` with local changes, or
/// `unknown` when built outside its repository.
pub const COMMIT: &str = env!("SERENYA_COMMIT");
/// Both, as shown to people.
pub const IDENTITY: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("SERENYA_COMMIT"), ")");
