#[cfg(all(any(feature = "http", feature = "gateway"), not(feature = "rustls_backend")))]
compile_error!(
    "You have the `http` or `gateway` feature enabled: the `rustls_backend` feature must be     selected to let Serenity use `http` or `gateway`."
);

fn main() {
    println!("cargo:rustc-check-cfg=cfg(tokio_unstable, ignore_serenity_deprecated)");
}
