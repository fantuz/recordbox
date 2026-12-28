//! Offline check for a fresh separation on a physical Mac (#263).
//! No library connection, migration, checkpoint download or saved-track lookup.

use super::{htdemucs, Stems, CATALOG};
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::time::Instant;

pub(crate) fn run(models: &Path) -> Result<serde_json::Value> {
    let model = &CATALOG[1];
    let checkpoint = models.join(model.files[0]);
    ensure!(
        super::checkpoint_ready(&checkpoint, model.checkpoint_bytes)
            .context("Cannot inspect HTDemucs")?,
        "Install the Prioritize speed model in STEMS preferences first"
    );
    let hash = super::sha_hex(&checkpoint).context("Cannot read HTDemucs")?;
    ensure!(
        Some(hash.as_str()) == model.sha256[0],
        "HTDemucs checkpoint digest mismatch"
    );

    let dir = tempfile::tempdir().context("Cannot create a temporary STEMS folder")?;
    let wav = dir.path().join("demo.wav");
    let demo = &crate::demo::DEMOS[0];
    let rate = htdemucs::SAMPLE_RATE;
    crate::demo::write_wav(&wav, rate, &crate::demo::synth(demo, rate))
        .context("Cannot write demo audio")?;
    let decoded = crate::audio::decode_file(wav.to_str().context("Invalid temporary path")?)
        .context("Cannot decode demo audio")?;
    let (audio, len) = super::planar_44k(&decoded.samples, decoded.sr);
    drop(decoded);

    let start = Instant::now();
    let device = super::device();
    let graph = htdemucs::Graph::load_selected(&checkpoint).context("Cannot load HTDemucs")?;
    let setup = start.elapsed();
    let mut segments = 0;
    let start = Instant::now();
    let result = htdemucs::separate(
        &graph,
        &device,
        &audio,
        len,
        &Default::default(),
        &mut |_, total| {
            segments = total;
            true
        },
    );
    let inference = start.elapsed();
    htdemucs::release_scratch();
    drop(graph);
    let parts = Stems {
        len,
        data: result.context("Demo separation failed")?,
    };
    let error = reconstruction_error(&audio, &parts)?;
    let cache = dir.path().join("demo.stems");
    super::save_with_policy(&cache, &parts, || None).context("Cannot save temporary STEMS")?;
    let loaded = super::load(&cache).context("Cannot reopen temporary STEMS")?;
    ensure!(
        loaded.len == len
            && loaded.data.len() == parts.data.len()
            && loaded
                .data
                .iter()
                .zip(&parts.data)
                .all(|(a, b)| (a - b.clamp(-1., 1.)).abs() <= 1. / 32767.),
        "Temporary STEMS failed the PCM16 round trip"
    );
    Ok(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "architecture": std::env::consts::ARCH,
        "demo": demo.name,
        "model_sha256": hash,
        "backend": if device.is_cpu() { "CPU" } else { "Apple Metal" },
        "forced_cpu": super::forced_cpu(),
        "sample_rate": rate,
        "frames": len,
        "segments": segments,
        "device_and_model_seconds": setup.as_secs_f64(),
        "inference_seconds": inference.as_secs_f64(),
        "relative_mix_rms_error": error,
        "temporary_cache_bytes": cache.metadata()?.len(),
        "pcm16_round_trip": true,
    }))
}

fn reconstruction_error(audio: &[f32], parts: &Stems) -> Result<f64> {
    let stereo = audio.len();
    ensure!(
        stereo > 0
            && parts.len.checked_mul(2) == Some(stereo)
            && stereo.checked_mul(4) == Some(parts.data.len()),
        "Incomplete STEMS"
    );
    let mut sum = vec![0.0; stereo];
    for source in parts.data.chunks_exact(stereo) {
        for (mix, sample) in sum.iter_mut().zip(source) {
            *mix += sample;
        }
    }
    let error = super::compare::relative_error(audio, &sum)?;
    ensure!(error < 0.1, "Reconstructed mix is below 20 dB SNR");
    Ok(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_incomplete_model_never_starts_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        assert!(run(&models).unwrap_err().to_string().contains("Install"));
        assert!(!models.exists());
        std::fs::create_dir(&models).unwrap();
        let checkpoint = models.join(CATALOG[1].files[0]);
        std::fs::write(&checkpoint, b"short").unwrap();
        assert!(run(&models).is_err());
        assert_eq!(std::fs::read(checkpoint).unwrap(), b"short");
    }

    #[test]
    fn demo_requires_four_complete_finite_stereo_parts_that_reconstruct_the_input() {
        let stereo = [0.5, -0.25, 1., -0.5];
        let mut parts = Stems {
            len: 2,
            data: [0.125, -0.0625, 0.25, -0.125].repeat(4),
        };
        assert_eq!(reconstruction_error(&stereo, &parts).unwrap(), 0.);
        parts.data[13] = f32::NAN;
        assert!(reconstruction_error(&stereo, &parts).is_err());
        parts.data.fill(0.);
        assert!(reconstruction_error(&stereo, &parts).is_err());
        parts.data.pop();
        assert!(reconstruction_error(&stereo, &parts).is_err());
    }
}
