use super::{
    tests::{cache, key, png, preview},
    *,
};
use crate::fork::ui::attach::tests::Harness;

fn avatar<'a>(
    harness: &Harness,
    cache: &'a mut Cache,
    ctx: &Context,
    key: MediaKey,
) -> Preview<'a> {
    let (client, _) = harness.app.client_for_buffer("relay/7").unwrap();
    let target = harness.app.fork.matrix.relay_target("relay/7").unwrap();
    cache.avatar(ctx, key, client, "relay/7", target, 16)
}

fn named_key(n: usize) -> MediaKey {
    MediaKey {
        uri: format!("mxc://example.org/avatar{n}"),
        ..key()
    }
}

fn completed(cache: &mut Cache, key: &MediaKey) -> PathBuf {
    let path = cache.entries[key].path.clone();
    assert!(cache.status_line(
        "relay/7",
        &format!(
            "matrix: Successfully downloaded media to {}",
            path.display()
        )
    ));
    path
}

#[test]
fn oversized_files_are_unlinked_and_actual_bytes_share_one_budget() {
    let harness = Harness::new();
    let mut cache = cache();
    let ctx = Context::default();
    for i in 0..16 {
        let key = named_key(i);
        assert!(matches!(
            avatar(&harness, &mut cache, &ctx, key.clone()),
            Preview::Loading
        ));
        let length = if i < 2 {
            MAX_BYTES + i as u64 + 1
        } else {
            MAX_BYTES - i as u64
        };
        File::create(&cache.entries[&key].path)
            .unwrap()
            .set_len(length)
            .unwrap();
        let path = completed(&mut cache, &key);
        if i < 2 {
            assert!(!path.exists(), "oversized file accepted");
            assert!(matches!(
                avatar(&harness, &mut cache, &ctx, key),
                Preview::Failed(_)
            ));
        } else {
            assert_eq!(cache.entries[&key].bytes, length);
            assert!(path.exists());
        }
    }
    let root = cache.directory().unwrap();
    let managed = root.files.lock().unwrap();
    let bytes: u64 = managed
        .iter()
        .map(|path| path.metadata().unwrap().len())
        .sum();
    assert!(bytes <= MAX_CACHE_BYTES);
    assert_eq!(
        bytes,
        cache.entries.values().map(|entry| entry.bytes).sum::<u64>()
    );
    assert_eq!(managed.len(), 12);
    drop(managed);
    // Reclaiming disk space must not discard failure state for entries
    // that already have no file.
    for i in 0..2 {
        assert!(matches!(
            avatar(&harness, &mut cache, &ctx, named_key(i)),
            Preview::Failed(_)
        ));
    }
    assert_eq!(harness.batches.lock().unwrap().len(), 16);
}

#[tokio::test]
async fn late_files_are_swept_without_replay_and_other_connections_keep_their_bytes() {
    let harness = Harness::new();
    let mut cache = cache();
    let ctx = Context::default();
    let key = key();
    avatar(&harness, &mut cache, &ctx, key.clone());
    let late = cache.entries[&key].path.clone();
    let another = MediaKey {
        conn: ConnId::from("relay-other"),
        ..key.clone()
    };
    // Use a second connection id and its exact output buffer against the
    // recording backend. The UI transport test supplies separate clients.
    let (client, _) = harness.app.client_for_buffer("relay/7").unwrap();
    let target = harness.app.fork.matrix.relay_target("relay/7").unwrap();
    cache.avatar(&ctx, another.clone(), client, "relay-other/7", target, 16);
    let other = cache.entries[&another].path.clone();
    fs::write(&other, png()).unwrap();
    let reply = |path: &Path| {
        format!(
            "matrix: Successfully downloaded media to {}",
            path.display()
        )
    };
    // Another buffer's line is hidden as GUI noise but never accepted as a result.
    assert!(cache.status_line("relay/7", &reply(&other)));
    assert!(cache.entries[&another].status.fetching());
    assert!(cache.status_line("relay-other/7", &reply(&other)));
    assert!(!cache.entries[&another].status.fetching());
    cache.reset_connection("relay");
    assert!(other.exists());
    fs::write(&late, b"late and unreplayed").unwrap();
    cache.initialize();
    tokio::time::timeout(Duration::from_secs(8), async {
        while late.exists() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the orphan sweep runs without a relay diagnostic or UI frame");
    assert!(other.exists());
    assert_eq!(cache.directory().unwrap().files.lock().unwrap().len(), 1);
    for _ in 0..2 {
        assert!(Cache::is_gui_diagnostic(&reply(&late)));
        assert!(cache.status_line("relay/7", &reply(&late)));
    }
    assert_eq!(cache.directory().unwrap().files.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn avatar_workers_keep_slots_through_disconnect_and_timeout() {
    let harness = Harness::new();
    let mut cache = cache();
    let ctx = Context::default();
    let (client, _) = harness.app.client_for_buffer("relay/7").unwrap();
    let target = harness.app.fork.matrix.relay_target("relay/7").unwrap();
    let mut releases = Vec::new();
    for i in 0..MAX_ACTIVE {
        let mut key = named_key(i);
        let buffer = if i < 2 { "disconnected/7" } else { "relay/7" };
        key.conn = ConnId::from(buffer.split_once('/').unwrap().0);
        let now = Instant::now();
        cache.begin(
            key.clone(),
            buffer,
            target.clone(),
            client,
            DecodeTarget::Avatar(16),
            now,
        );
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        releases.push(tx);
        cache.read_with(&key, DecodeTarget::Avatar(16), now, move |_, _| {
            let _ = rx.recv();
            Err("test worker stopped".into())
        });
    }
    cache.reset_connection("disconnected");
    cache.tick(&ctx, Instant::now() + UI_DEADLINE + Duration::from_secs(1));
    assert!(cache.entries.values().all(|entry| !entry.status.active()));
    assert!(matches!(
        avatar(&harness, &mut cache, &ctx, named_key(9)),
        Preview::Waiting
    ));
    releases.clear();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if matches!(
                avatar(&harness, &mut cache, &ctx, named_key(9)),
                Preview::Loading
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn mixed_visible_surfaces_each_get_a_slot_and_avatar_retry_is_slow() {
    for first in [Kind::Avatar, Kind::Inline] {
        let harness = Harness::new();
        let mut cache = cache();
        let ctx = Context::default();
        let request = |cache: &mut Cache, kind, n| match kind {
            Kind::Avatar => matches!(
                avatar(&harness, cache, &ctx, named_key(n)),
                Preview::Loading
            ),
            Kind::Inline => matches!(
                preview(&harness.app, cache, &ctx, named_key(n)),
                Preview::Loading
            ),
        };
        for i in 0..3 {
            assert!(request(&mut cache, first, i));
        }
        assert!(!request(&mut cache, first, 3));
        assert!(request(&mut cache, first.other(), 4));
        let avatar_id = if first == Kind::Avatar { 0 } else { 4 };
        let key = named_key(avatar_id);
        let at = cache.entries[&key].deadline;
        assert!(at <= Instant::now() + UI_DEADLINE);
        cache.tick(&ctx, at);
        let retry = cache.entries[&key].failures[Kind::Avatar.index()]
            .as_ref()
            .unwrap()
            .retry
            .unwrap();
        assert_eq!(retry, at + AVATAR_RETRY);
        assert!(!request(&mut cache, Kind::Avatar, avatar_id));
        assert_eq!(harness.batches.lock().unwrap().len(), 4);
        cache.entries.get_mut(&key).unwrap().failures[Kind::Avatar.index()]
            .as_mut()
            .unwrap()
            .retry = Some(Instant::now());
        assert!(request(&mut cache, Kind::Avatar, avatar_id));
        assert_eq!(harness.batches.lock().unwrap().len(), 5);
    }
}

// The CRC keeps the synthetic PNG header valid after changing its dimensions.
fn png_dimensions(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = png();
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let mut crc = !0u32;
    for byte in &bytes[12..29] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
    bytes
}

#[tokio::test]
async fn avatar_worker_rejects_large_svg_and_truncated_images_and_uses_first_frame() {
    let harness = Harness::new();
    let mut cache = cache();
    let ctx = Context::default();
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        for color in [[120, 50, 20, 255], [25, 200, 5, 255]] {
            let image = image::RgbaImage::from_pixel(8, 8, image::Rgba(color));
            encoder.encode_frame(image::Frame::new(image)).unwrap();
        }
    }
    for (i, (bytes, reason)) in [
        (png_dimensions(2049, 1), Some("too large")),
        (png_dimensions(2001, 2000), Some("too large")),
        (png_dimensions(5000, 5000), Some("too large")),
        (
            b"<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'/>".to_vec(),
            Some(""),
        ),
        (png()[..35].to_vec(), Some("")),
        (gif, None),
    ]
    .into_iter()
    .enumerate()
    {
        let key = named_key(i);
        avatar(&harness, &mut cache, &ctx, key.clone());
        fs::write(&cache.entries[&key].path, bytes).unwrap();
        completed(&mut cache, &key);
        assert!(matches!(
            avatar(&harness, &mut cache, &ctx, key.clone()),
            Preview::Loading
        ));
        tokio::time::timeout(Duration::from_secs(3), async {
            while cache.entries[&key].status.active() {
                cache.tick(&ctx, Instant::now());
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        if let Some(reason) = reason {
            for _ in 0..3 {
                assert!(matches!(avatar(&harness, &mut cache, &ctx, key.clone()),
                    Preview::Failed(message) if !message.is_empty() && message.contains(reason)));
            }
            assert_eq!(harness.batches.lock().unwrap().len(), i + 1);
        } else {
            let id = match avatar(&harness, &mut cache, &ctx, key) {
                Preview::Image(texture) => texture.id(),
                _ => panic!("GIF did not produce a texture"),
            };
            let mut output = ctx.run_ui(Default::default(), |_| {});
            let delta = output.textures_delta.set[&id].last().unwrap();
            let egui::ImageData::Color(image) = &delta.image;
            assert_eq!(
                image.pixels[8 * 16 + 8],
                egui::Color32::from_rgb(120, 50, 20)
            );
            output.textures_delta.clear();
        }
    }
}

#[test]
fn avatar_texture_capacity_protects_visible_slots_and_evicts_lru_not_fifo() {
    let harness = Harness::new();
    let mut cache = cache();
    let ctx = Context::default();
    let target = DecodeTarget::Avatar(16);
    let image = ColorImage::filled([16; 2], egui::Color32::WHITE);
    for i in 0..MAX_AVATAR_TEXTURES {
        let handle = ctx.load_texture("fixture", image.clone(), egui::TextureOptions::LINEAR);
        cache.textures.insert(
            (named_key(i), target),
            Texture {
                handle,
                touched: i as u64,
                frame: 0,
                painted: false,
            },
        );
    }
    cache.touch = MAX_AVATAR_TEXTURES as u64;
    let draw = |cache: &mut Cache, leave: Option<usize>| {
        let mut surplus = false;
        let mut output = ctx.run_ui(Default::default(), |_| {
            // The surplus is drawn first, before any admitted avatar.
            surplus = matches!(
                avatar(&harness, cache, &ctx, named_key(MAX_AVATAR_TEXTURES)),
                Preview::Offscreen
            );
            for i in 0..MAX_AVATAR_TEXTURES {
                if leave != Some(i) {
                    assert!(matches!(
                        avatar(&harness, cache, &ctx, named_key(i)),
                        Preview::Image(_)
                    ));
                }
            }
        });
        output.textures_delta.clear();
        (
            surplus,
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        )
    };
    for _ in 0..6 {
        assert!(draw(&mut cache, None).0);
    }
    assert_eq!(draw(&mut cache, None), (true, Duration::MAX));
    assert!(harness.batches.lock().unwrap().is_empty());
    let (_, repaint) = draw(&mut cache, Some(1));
    assert_eq!(
        repaint,
        POLL,
        "a departed avatar schedules a delayed chance to free its slot"
    );
    assert!(!draw(&mut cache, Some(1)).0);
    assert_eq!(harness.batches.lock().unwrap().len(), 1);

    // Age both candidates away from the viewport. Make the oldest
    // insertion newer by painting it one last time.
    ctx.run_ui(Default::default(), |_| {
        assert!(matches!(
            avatar(&harness, &mut cache, &ctx, named_key(0)),
            Preview::Image(_)
        ));
    })
    .drop_without_applying_deltas();
    for _ in 0..2 {
        ctx.run_ui(Default::default(), |_| {})
            .drop_without_applying_deltas();
    }
    assert!(cache.avatar_space(ctx.cumulative_frame_nr(), true));
    assert!(cache.textures.contains_key(&(named_key(0), target)));
    assert!(!cache.textures.contains_key(&(named_key(1), target)));
}
