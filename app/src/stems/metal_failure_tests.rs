//! #263: a Metal pipeline that fails during a job pauses Metal for the session and becomes a
//! `MetalFailure`, which the interface offers to retry on the CPU with the same model. There
//! is no Mac here: the failure is the error a job would return, built from the same text.

use super::*;

const TEST: &str =
    "stems::metal_failure_tests::a_metal_pipeline_failure_pauses_metal_for_the_session";
const CHILD: &str = "RECORDBOX_TEST_METAL_PIPELINE_FAILURE";

/// A failure as it reaches the job: a Candle error, with the segment as context.
fn failed_segment(cause: &str) -> anyhow::Error {
    anyhow::Error::from(candle_core::Error::Msg(cause.to_owned()))
        .context("Separation segment 1 of 9")
}

fn fused(name: &str, detail: &str) -> anyhow::Error {
    failed_segment(&backend::metal_pipeline_message(name, detail))
}

#[test]
fn only_a_metal_pipeline_failure_on_metal_is_classified() {
    let error = fused("conv1d", "MTLLibraryErrorDomain code 3");
    assert_eq!(
        metal_pipeline_failure(&error, true).as_deref(),
        Some("Metal conv1d pipeline failed (MTLLibraryErrorDomain code 3)")
    );
    // Candle's own Metal operations, as 0.11.5 reported it in #263.
    let candle = failed_segment("Metal error Failed to create pipeline");
    assert!(metal_pipeline_failure(&candle, true).is_some());
    // Another device, or another error, is never a Metal pipeline failure.
    assert!(metal_pipeline_failure(&error, false).is_none());
    for other in [
        "stopped",
        "Metal buffer allocation failed",
        "invalid checkpoint",
        "the conv1d pipeline failed (not Metal)",
    ] {
        assert!(
            metal_pipeline_failure(&failed_segment(other), true).is_none(),
            "{other}"
        );
    }
    // Off Metal the error comes back unchanged and nothing is paused.
    let unchanged = after_failure(error, false);
    assert!(!unchanged.is::<MetalFailure>());
    assert!(format!("{unchanged:#}").contains("Separation segment 1 of 9"));
    assert!(backend::metal_hold().is_none());
}

#[test]
fn a_metal_pipeline_failure_pauses_metal_for_the_session() {
    if std::env::var_os(CHILD).is_none() {
        // The pause lasts as long as the process, so the failure gets a process of its own.
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "child test did not run"
        );
        return;
    }

    let error = after_failure(fused("conv1d", "MTLLibraryErrorDomain code 3"), true);
    assert!(error.is::<MetalFailure>());
    let text = error.to_string();
    assert!(
        text.starts_with(
            "Separation segment 1 of 9: Metal conv1d pipeline failed (MTLLibraryErrorDomain code 3)."
        ),
        "{text}"
    );
    assert!(text.contains("Metal is paused for this session"), "{text}");
    assert!(text.contains("same model on the CPU"), "{text}");

    // Paused for the session, keeping the first reason.
    let reason = backend::metal_hold().expect("Metal is paused");
    assert_eq!(backend_hold(), Some(reason));
    assert_eq!(
        reason,
        "Metal paused for this session · Metal conv1d pipeline failed (MTLLibraryErrorDomain code 3)"
    );
    assert!(after_failure(fused("MLX GEMM", "second"), true).is::<MetalFailure>());
    assert_eq!(backend::metal_hold(), Some(reason));

    // GPU requests are refused with the same failure, so the interface offers the CPU; the CPU
    // still works, and nothing selects the GPU again.
    for mode in [SeparationDevice::Selected, SeparationDevice::GpuOnly] {
        let refused = mode.device().unwrap_err();
        assert!(refused.is::<MetalFailure>(), "{refused:#}");
        assert_eq!(refused.to_string(), reason);
        // A failure that is already a MetalFailure is not wrapped again.
        let kept = after_failure(refused, true);
        assert_eq!(kept.to_string(), reason);
    }
    assert!(SeparationDevice::Cpu.device().unwrap().is_cpu());
    assert!(device().is_cpu());
    assert!(!gpu_active());
    assert_eq!(backend_label(), reason);
}
