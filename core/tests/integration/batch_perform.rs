//! `engine::batch::perform` admission control under failure.

use momentstays_core::engine::batch::perform;
use momentstays_core::engine::StopToken;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn a_panicking_item_releases_its_budget_instead_of_hanging_the_batch() {
    // Missing files are charged the whole memory budget, so the second
    // item can only start once the first item's reservation is released.
    let files: Vec<PathBuf> = (0..3)
        .map(|i| PathBuf::from(format!("/nonexistent/momentstays-perform-{i}.jpg")))
        .collect();
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let token = StopToken::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            perform(
                &files,
                2,
                true,
                &token,
                |i| {
                    if i == 0 {
                        panic!("item 0 fails");
                    }
                    i
                },
                |_, _| {},
            )
        }));
        let _ = done.send(result.is_err());
    });
    // Before the fix the leaked reservation kept the other worker waiting
    // for budget forever, so `perform` never returned.
    let panicked = wait
        .recv_timeout(Duration::from_secs(20))
        .expect("perform returned instead of hanging");
    assert!(panicked, "the item's panic is still reported to the caller");
}

#[test]
fn bounded_workers_overlap_and_stop_dispatching_after_cancellation() {
    // Formerly a Swift check of `BatchScheduling.perform` (WorkspaceModelTests).
    use momentstays_core::engine::batch::perform_costs;
    use std::sync::{Arc, Barrier, Mutex};
    let token = StopToken::new();
    let barrier = Arc::new(Barrier::new(2));
    let state = Mutex::new((0usize, 0usize));
    let mut finished = 0;
    let (peak, reserved) = perform_costs(
        &[64 << 20; 8],
        1 << 30,
        2,
        &token,
        |i| {
            {
                let mut s = state.lock().unwrap();
                s.0 += 1;
                s.1 = s.1.max(s.0);
            }
            barrier.wait();
            state.lock().unwrap().0 -= 1;
            i
        },
        |_, _| {
            finished += 1;
            if finished == 1 {
                token.cancel();
            }
        },
    );
    assert_eq!(state.lock().unwrap().1, 2, "two workers overlap");
    assert_eq!(peak, 2);
    assert_eq!(reserved, 128 << 20);
    assert!(finished <= 2, "no item starts after cancellation");
}

#[test]
fn heavy_options_distinguish_passthrough_from_pixel_and_cover_work() {
    use momentstays_core::engine::batch::is_heavy_options;
    use momentstays_core::engine::options::ConversionOptions;

    let passthrough = ConversionOptions::default();
    assert!(!is_heavy_options(&passthrough));

    let cover_idx = ConversionOptions {
        cover_index: Some(1),
        ..Default::default()
    };
    assert!(is_heavy_options(&cover_idx));

    let mut cover_sel = ConversionOptions::default();
    cover_sel.cover_selections.insert("/tmp/a.jpg".into(), 0);
    assert!(is_heavy_options(&cover_sel));

    let candidates = ConversionOptions {
        output_mode: "livephoto+candidates".into(),
        ..Default::default()
    };
    assert!(is_heavy_options(&candidates));

    let legacy_hdr = ConversionOptions {
        legacy_hdr: true,
        ..Default::default()
    };
    assert!(is_heavy_options(&legacy_hdr));

    let android_passthrough = ConversionOptions {
        direction: "to-android".into(),
        ..Default::default()
    };
    assert!(!is_heavy_options(&android_passthrough));

    let mut android_reencode = android_passthrough.clone();
    android_reencode.android.preserve_jpeg = false;
    assert!(is_heavy_options(&android_reencode));
}
