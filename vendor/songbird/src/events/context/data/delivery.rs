/// How many of the packets sent lately the voice server did not get, as it reports
/// itself.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct DeliveryData {
    /// The share of packets that were lost, from 0 to 1. Those that were made up for
    /// by repeating them may not be in it.
    pub lost: f32,
    /// Packets are being sent more than once to make up for the losses.
    pub repeating: bool,
}
