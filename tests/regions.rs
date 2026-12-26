use japanese_subtitle_ocr::{regions::*, *};

fn whole(y: f32) -> Vec<RegionTrack> {
    vec![RegionTrack {
        lane: SubtitleLane::Single,
        region: Region {
            x: 0.1,
            y,
            w: 0.8,
            h: 0.2,
        },
    }]
}
#[test]
fn areas_are_kept_under_a_name() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(FILE);
    let mut presets = Presets::load(&path).unwrap();
    assert!(presets.all().is_empty() && presets.current().is_none());
    assert_eq!(presets.store("  하단 자막 ", whole(0.7)), "하단 자막");
    assert_eq!(
        presets.store("좌우 대담", RegionTrack::split().to_vec()),
        "좌우 대담"
    );
    // Without a name a free one is found.
    assert_eq!(presets.store("", whole(0.1)), "영역 1");
    assert_eq!(presets.store(" ", whole(0.2)), "영역 2");
    presets.select(Some("좌우 대담"));
    presets.save(&path)?;
    // Everything is back after a restart, including the one in use.
    let mut again = Presets::load(&path).unwrap();
    let names: Vec<_> = again.all().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["하단 자막", "좌우 대담", "영역 1", "영역 2"]);
    let used = again.current().unwrap();
    assert!(used.matches(&RegionTrack::split()));
    assert!(!used.matches(&whole(0.7)));
    // The same name replaces the areas and stays in its place.
    again.store("하단 자막", whole(0.75));
    assert_eq!(again.all().len(), 4);
    assert_eq!(again.current().unwrap().name, "하단 자막");
    assert!(again.all()[0].matches(&whole(0.75)));
    assert!(!again.all()[0].matches(&whole(0.76)), "moved a little");
    // Removing the one in use leaves none in use.
    again.remove("하단 자막");
    assert!(again.current().is_none() && again.get("하단 자막").is_none());
    again.select(Some("없는 이름"));
    assert!(again.current().is_none());
    again.save(&path)?;
    assert_eq!(Presets::load(&path).unwrap().all().len(), 3);
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1, "no drafts left");
    Ok(())
}
#[test]
fn a_damaged_file_is_moved_aside_and_odd_areas_are_skipped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(FILE);
    std::fs::write(&path, "{ \"presets\": [")?;
    let error = Presets::load(&path).unwrap_err();
    assert!(error.contains("손상"), "{error}");
    let kept = std::fs::read_to_string(path.with_extension("bak"))?;
    assert_eq!(kept, "{ \"presets\": [");
    assert!(Presets::load(&path).unwrap().all().is_empty());
    let area = |x: f32, w: f32| serde_json::json!({"x": x, "y": 0.5, "w": w, "h": 0.2});
    let one = |name: &str, lane: &str, region| serde_json::json!({"name": name, "tracks": [{"lane": lane, "region": region}]});
    let file = serde_json::json!({
        "presets": [
            one("맞음", "single", area(0.1, 0.8)),
            one("화면 밖", "single", area(0.5, 0.8)),
            one("크기 없음", "single", area(0.5, 0.)),
            one("한쪽만", "left", area(0.1, 0.3)),
            one(" ", "single", area(0.1, 0.8)),
        ],
        "current": "화면 밖"
    });
    std::fs::write(&path, file.to_string())?;
    let presets = Presets::load(&path).unwrap();
    assert_eq!(presets.all().len(), 1);
    assert!(presets.get("맞음").is_some() && presets.current().is_none());
    Ok(())
}
#[test]
fn areas_that_could_not_be_read_for_a_while_are_not_lost() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(FILE);
    let away = dir.path().join("away");
    let mut stored = Presets::default();
    stored.store("하단 자막", whole(0.7));
    stored.store("상단 자막", whole(0.1));
    stored.save(&path)?;
    // Something that is there but cannot be read as a file.
    std::fs::rename(&path, &away)?;
    std::fs::create_dir(&path)?;
    let error = Presets::load(&path).unwrap_err();
    assert!(!error.contains("손상"), "{error}");
    let mut presets = Presets::default();
    presets.store("상단 자막", whole(0.2));
    presets.store("새 영역", whole(0.5));
    assert!(presets.save(&path).is_err(), "still unreadable");
    assert_eq!(presets.all().len(), 2, "kept for this run");
    std::fs::remove_dir(&path)?;
    std::fs::rename(&away, &path)?;
    presets.save(&path)?;
    let again = Presets::load(&path).unwrap();
    let names: Vec<_> = again.all().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["하단 자막", "상단 자막", "새 영역"]);
    assert!(again.get("상단 자막").unwrap().matches(&whole(0.2)));
    assert_eq!(again.current().unwrap().name, "새 영역");
    // Taken along once only: what is removed afterwards stays removed.
    presets.remove("하단 자막");
    presets.save(&path)?;
    assert_eq!(Presets::load(&path).unwrap().all().len(), 2);
    // Damaged only by the time of saving: moved aside, and the new areas are written.
    std::fs::write(&path, "{")?;
    let mut late = Presets::default();
    late.store("나중", whole(0.3));
    late.save(&path)?;
    assert!(Presets::load(&path).unwrap().get("나중").is_some());
    assert_eq!(std::fs::read_to_string(path.with_extension("bak"))?, "{");
    Ok(())
}
#[test]
fn a_file_saved_by_notepad_is_read() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(FILE);
    let mut presets = Presets::default();
    presets.store("하단 자막", whole(0.7));
    presets.save(&path)?;
    let mut marked = b"\xef\xbb\xbf".to_vec();
    marked.extend(std::fs::read(&path)?);
    std::fs::write(&path, marked)?;
    assert!(Presets::load(&path).unwrap().get("하단 자막").is_some());
    assert!(!path.with_extension("bak").exists());
    Ok(())
}
