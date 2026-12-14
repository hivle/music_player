//! WinPlayer application entry point. Placeholder until the UI is ported.

fn main() {
    let t = wp_core::track::TrackInfo {
        title: "WinPlayer".into(),
        ..Default::default()
    };
    println!(
        "{} {} (Rust port in progress)",
        t.display_name(),
        env!("CARGO_PKG_VERSION")
    );
}
