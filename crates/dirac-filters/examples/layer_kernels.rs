//! Print each layer's phase-averaged kernel summary and its time-varying
//! (aliasing) energy relative to the kernel.
use avrcal_dirac_filters::design::RESAMPLER_39;
use avrcal_dirac_filters::model::layer_kernels;

fn main() {
    for (layer, k) in layer_kernels(&RESAMPLER_39, 16384).iter().enumerate() {
        let peak = k.kernel.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap();
        println!(
            "layer {layer}: peak {:.4} at sample {}, time-varying energy {:.2} dB re kernel",
            peak.1,
            peak.0,
            10.0 * k.time_varying_ratio.max(1e-30).log10()
        );
    }
}
