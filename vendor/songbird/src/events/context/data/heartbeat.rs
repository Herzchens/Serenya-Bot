use std::time::Duration;

/// How the voice gateway answered a heartbeat, which tells how good the path
/// to it is while nothing is wrong enough to end the connection.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct HeartbeatData {
    /// Time until the answer arrived. `None` if there was none by the time the
    /// next heartbeat was due.
    pub round_trip: Option<Duration>,
}
