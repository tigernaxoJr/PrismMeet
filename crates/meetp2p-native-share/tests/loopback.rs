//! Native capture -> native sender -> in-process libwebrtc receiver.
//!
//! Needs an interactive desktop session (real screen capture), so it is `#[ignore]`d by default:
//! `cargo test -p meetp2p-native-share --release -- --ignored --nocapture`
#![cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::peer_connection::AnswerOptions;
use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::stats::RtcStats;
use meetp2p_native_share::{NativeShare, ShareEvent, SourceKind, StartOptions};
use tokio::sync::mpsc;

#[test]
fn support_is_reported() {
    let s = meetp2p_native_share::support();
    println!("{s:?}");
    assert!(s.supported);
    assert!(!s.video_codecs.is_empty(), "encoder factory should offer at least one codec");
}

#[test]
fn unknown_source_is_rejected() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let err = rt.block_on(NativeShare::start(
        StartOptions {
            kind: SourceKind::Screen,
            source_id: Some("987654321".into()),
            include_audio: false,
            max_fps: 30,
            max_bitrate_bps: 1_000_000,
            ice_servers: vec![],
            preferred_codec: None,
        },
        Arc::new(|_| {}),
    ));
    // Without Screen Recording permission (e.g. a CI runner) macOS may refuse earlier.
    assert!(matches!(
        err,
        Err(meetp2p_native_share::NativeShareError::SourceNotFound
            | meetp2p_native_share::NativeShareError::CaptureInit(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs an interactive desktop"]
async fn loopback_delivers_frames_and_stops_cleanly() {
    let screen = meetp2p_native_share::list_sources()
        .expect("list sources")
        .into_iter()
        .find(|s| s.kind == SourceKind::Screen)
        .expect("at least one screen");

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<ShareEvent>();
    let share = Arc::new(
        NativeShare::start(
            StartOptions {
                kind: SourceKind::Screen,
                source_id: Some(screen.id.clone()),
                include_audio: false,
                max_fps: 30,
                max_bitrate_bps: 2_500_000,
                ice_servers: vec![],
                preferred_codec: None,
            },
            Arc::new(move |e| {
                let _ = ev_tx.send(e);
            }),
        )
        .await
        .expect("start"),
    );

    // Viewer: a plain libwebrtc peer connection acting like the browser side.
    let factory = PeerConnectionFactory::default();
    let viewer = factory.create_peer_connection(RtcConfiguration::default()).unwrap();
    let (cand_tx, mut cand_rx) = mpsc::unbounded_channel::<IceCandidate>();
    viewer.on_ice_candidate(Some(Box::new(move |c| {
        let _ = cand_tx.send(c);
    })));

    let offer = share.create_offer("viewer").await.expect("offer");
    assert!(offer.contains("m=video"), "offer must carry video");
    viewer
        .set_remote_description(SessionDescription::parse(&offer, SdpType::Offer).unwrap())
        .await
        .unwrap();
    let answer = viewer.create_answer(AnswerOptions::default()).await.unwrap();
    let answer_sdp = answer.to_string();
    viewer.set_local_description(answer).await.unwrap();
    share.accept_answer("viewer", &answer_sdp).await.expect("answer");

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut decoded = 0u32;
    let mut size = (0, 0);
    while Instant::now() < deadline {
        while let Ok(ev) = ev_rx.try_recv() {
            if let ShareEvent::IceCandidate { candidate, sdp_mid, sdp_mline_index, .. } = ev {
                let c = IceCandidate::parse(&sdp_mid, sdp_mline_index, &candidate).unwrap();
                let _ = viewer.add_ice_candidate(c).await;
            }
        }
        while let Ok(c) = cand_rx.try_recv() {
            share
                .add_remote_candidate("viewer", &c.candidate(), &c.sdp_mid(), c.sdp_mline_index())
                .await
                .unwrap();
        }
        for r in viewer.get_stats().await.unwrap_or_default() {
            if let RtcStats::InboundRtp(i) = r
                && i.stream.kind == "video"
            {
                decoded = i.inbound.frames_decoded;
                size = (i.inbound.frame_width, i.inbound.frame_height);
            }
        }
        if decoded >= 10 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let stats = share.stats().await;
    println!("capture: {:?}", stats.capture);
    println!("peers: {:?}", stats.peers);
    println!("viewer decoded {decoded} frames at {}x{}", size.0, size.1);
    // WGC only delivers frames on screen change; the 1 s refresh keeps a static screen flowing.
    assert!(decoded >= 10, "viewer decoded only {decoded} frames");
    assert!(stats.capture.frames_captured > 0);

    share.stop();
    share.stop(); // idempotent
    assert!(matches!(
        share.create_offer("late").await,
        Err(meetp2p_native_share::NativeShareError::Stopped)
    ));
    viewer.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs an interactive desktop"]
async fn compare_codecs_encode_time() {
    let screen = meetp2p_native_share::list_sources()
        .expect("list sources")
        .into_iter()
        .find(|s| s.kind == SourceKind::Screen)
        .expect("at least one screen");

    let factory = PeerConnectionFactory::default();
    for codec_name in ["VP8", "H264", "VP9"] {
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<ShareEvent>();
        let share = Arc::new(
            NativeShare::start(
                StartOptions {
                    kind: SourceKind::Screen,
                    source_id: Some(screen.id.clone()),
                    include_audio: false,
                    max_fps: 30,
                    max_bitrate_bps: 2_500_000,
                    ice_servers: vec![],
                    preferred_codec: Some(codec_name.into()),
                },
                Arc::new(move |e| {
                    let _ = ev_tx.send(e);
                }),
            )
            .await
            .expect("start"),
        );

        let viewer = factory.create_peer_connection(RtcConfiguration::default()).unwrap();
        let (cand_tx, mut cand_rx) = mpsc::unbounded_channel::<IceCandidate>();
        viewer.on_ice_candidate(Some(Box::new(move |c| {
            let _ = cand_tx.send(c);
        })));

        let offer = share.create_offer("viewer").await.expect("offer");
        viewer
            .set_remote_description(SessionDescription::parse(&offer, SdpType::Offer).unwrap())
            .await
            .unwrap();
        let answer = viewer.create_answer(AnswerOptions::default()).await.unwrap();
        let answer_sdp = answer.to_string();
        viewer.set_local_description(answer).await.unwrap();
        share.accept_answer("viewer", &answer_sdp).await.expect("answer");

        // Warmup 2s + measure 8s
        let start = Instant::now();
        let mut snap0 = None;
        while start.elapsed() < Duration::from_secs(10) {
            while let Ok(ev) = ev_rx.try_recv() {
                if let ShareEvent::IceCandidate { candidate, sdp_mid, sdp_mline_index, .. } = ev {
                    let c = IceCandidate::parse(&sdp_mid, sdp_mline_index, &candidate).unwrap();
                    let _ = viewer.add_ice_candidate(c).await;
                }
            }
            while let Ok(c) = cand_rx.try_recv() {
                share
                    .add_remote_candidate("viewer", &c.candidate(), &c.sdp_mid(), c.sdp_mline_index())
                    .await
                    .unwrap();
            }
            if snap0.is_none() && start.elapsed() >= Duration::from_secs(2) {
                snap0 = Some((Instant::now(), share.stats().await));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let (t0, s0) = snap0.expect("warmup snapshot");
        let dt = t0.elapsed().as_secs_f64();
        let s1 = share.stats().await;
        let p0 = s0.peers.first().cloned().unwrap_or_default();
        let p1 = s1.peers.first().cloned().unwrap_or_default();
        let fe = p1.frames_encoded.saturating_sub(p0.frames_encoded);
        let enc_ms_total = p1.avg_encode_ms * p1.frames_encoded as f64 - p0.avg_encode_ms * p0.frames_encoded as f64;
        let window_avg_encode_ms = if fe > 0 { enc_ms_total / fe as f64 } else { 0.0 };
        let kbps = ((p1.bytes_sent.saturating_sub(p0.bytes_sent)) as f64 * 8.0 / dt / 1000.0).round();

        println!(
            "[{codec_name}] negotiated={} encoder={} hw={} size={}x{} frames_encoded={} fps={:.1} kbps={kbps} avg_encode_ms={window_avg_encode_ms:.2} ql={} capture_ms={:.2} convert_ms={:.2}",
            p1.codec,
            p1.encoder,
            p1.hardware_encoder,
            p1.width,
            p1.height,
            fe,
            fe as f64 / dt,
            p1.quality_limitation,
            s1.capture.avg_capture_ms,
            s1.capture.avg_convert_ms,
        );
        assert!(
            p1.codec.eq_ignore_ascii_case(&format!("video/{codec_name}")),
            "expected video/{codec_name}, got {}",
            p1.codec
        );
        assert!(p1.frames_encoded > 0, "{codec_name}: no frames encoded");

        share.stop();
        viewer.close();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
