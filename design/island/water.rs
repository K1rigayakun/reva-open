//! Sample the same analytic surface in both directions. The webview retains
//! phase per satellite, so reversal never needs a new path or an IPC round trip.
use std::fmt::Write;

fn smooth(t: f64) -> f64 {
    let x = t.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

fn pulse(t: f64, k: f64, drag: f64) -> f64 {
    let omega = (k - drag * drag).sqrt();
    (-drag * t).exp() * (omega * t).sin() / omega
}

fn profile(t: f64) -> [f64; 7] {
    let pull = smooth(t / 0.52);
    let travel = smooth((t - 0.34) / 0.52);
    let snap = smooth((t - 0.235) / 0.285);
    let bloom = smooth((t - 0.555) / 0.385);
    let after = ((t - 0.52) * 0.76).max(0.);
    let release = pulse(after, 820., 14.) * 35. * (1. - smooth((t - 0.89) / 0.11));
    let rim = smooth(t / 0.17) * (1. - snap).sqrt();
    let taper = smooth(t / 0.28) * (1. - smooth((t - 0.50) / 0.257));
    // A flattened nose becomes a falling teardrop and then a rounded rectangle.
    let radius = smooth(t / 0.36) * (1. - 0.17 * taper);
    [pull, travel, rim, taper, radius, bloom, release]
}

fn main() {
    let mut data = String::from("const water=[");
    for i in 0..=240 {
        let t = f64::from(i) / 240.;
        let [a, b, c, d, e, f, g] = profile(t);
        let h = pulse(t, 350., 9.5) * (1. - smooth((t - 0.82) / 0.18));
        let j = pulse(t, 430., 10.5) * (1. - smooth((t - 0.82) / 0.18));
        writeln!(
            &mut data,
            "[{a:.6},{b:.6},{c:.6},{d:.6},{e:.6},{f:.6},{g:.6},{h:.7},{j:.7}],"
        )
        .unwrap();
    }
    println!("{data}];");
}
