#[cfg(all(feature = "driver", not(feature = "rustls")))]
compile_error!(
    "You have the `driver` feature enabled: the `rustls` feature must be selected to let     Songbird's driver use websockets."
);

#[cfg(any(
    all(feature = "driver", feature = "tws", feature = "tungstenite"),
    all(feature = "driver", not(feature = "tws"), not(feature = "tungstenite"))
))]
compile_error!(
    "You have the `driver` feature enabled: \
    this requires you specify either: \n\
    - `tungstenite` (recommended with serenity)\n\
    - or `tws` (recommended with twilight).\n\
    You have either specified none, or both - choose exactly one."
);

fn main() {}
