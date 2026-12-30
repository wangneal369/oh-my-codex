#![cfg(test)]

use super::*;
use crate::app::agents_overview::tests::overview_thread;
use crate::app_server_session::ThreadParamsMode;
use codex_app_server_protocol::ThreadStatus::Idle;
use pretty_assertions::assert_eq;

impl OverviewPins {
    pub(in crate::app) fn shared(ids: Vec<ThreadId>) -> Self {
        Self {
            shared: SharedPins::Listed(ids),
            ..Self::default()
        }
    }
}

#[tokio::test]
async fn cloud_device_pins_keep_order_and_scope_after_search() -> color_eyre::Result<()> {
    let home = tempfile::tempdir()?;
    let file = pin_file(home.path(), ("alice", "work"));
    let [first, second, shared] = std::array::from_fn(|_| ThreadId::new());
    for id in [first, second, first] {
        save_device_pin(&file, id, /*pinned*/ true)?;
    }
    for viewer in [("bob", "work"), ("alice", "personal")] {
        assert!(read_ids(&pin_file(home.path(), viewer))?.is_empty());
    }
    let mut pins = OverviewPins::default();
    pins.read_device(file.clone()).await?;
    assert_eq!(pins.target(shared), None);
    assert_eq!(pins.target(first), Some(PinTarget::Device));
    pins.shared = SharedPins::Disabled;
    assert_eq!(pins.target(shared), Some(PinTarget::Device));
    pins.shared = SharedPins::Listed(vec![shared]);
    let mut app = crate::app::test_support::make_test_app().await;
    let owner = BackendId::new();
    assert_eq!(pins.ids(&app, owner).copied().collect::<Vec<_>>(), [shared]);
    app.agents_overview.pins_by_backend.insert(owner, pins);
    app.agents_overview.view().history = Some(Default::default());
    let hits = [second, first].map(|id| {
        let mut row = overview_thread(id, /*parent_thread_id*/ None, "Task", Idle);
        row.originator = Some("codex_cloud".into());
        (row, false)
    });
    let cursor = Default::default();
    let scan = uuid::Uuid::nil();
    app.apply_agents_overview_search_page(scan, owner, hits.into(), cursor, /*ok*/ true);
    app.agents_overview.view().finish_search();
    app.threads.overview.search_matches.clear();
    let mut pins = app.agents_overview.pins_by_backend.remove(&owner).unwrap();
    let ordered = |owner| pins.ids(&app, owner).copied().collect::<Vec<_>>();
    assert_eq!(ordered(BackendId::new()), [shared]);
    assert_eq!(ordered(owner), [shared, first, second]);
    assert_eq!(pins.target(first), Some(PinTarget::Device));
    save_device_pin(&file, first, /*pinned*/ false)?;
    pins.update(first, /*pinned*/ false, PinTarget::Device);
    assert_eq!(read_ids(&file)?, vec![second]);
    assert_eq!(pins.target(first), Some(PinTarget::Shared));
    pins.shared = SharedPins::Listed(vec![shared, second]);
    assert_eq!(pins.target(second), Some(PinTarget::SharedAndDevice));
    let invalid = br#"["private-invalid-id"]"#;
    std::fs::write(&file, invalid)?;
    let error = pins.read_device(file.clone()).await.unwrap_err();
    assert!(!format!("{error:?} {error}").contains("private-invalid-id"));
    assert_eq!(pins.target(second), Some(PinTarget::SharedAndDevice));
    assert!(save_device_pin(&file, second, /*pinned*/ false).is_err());
    assert_eq!(std::fs::read(&file)?, invalid);

    let mut fresh = OverviewPins::shared(vec![shared]);
    assert!(fresh.read_device(file.clone()).await.is_err());
    assert!(fresh.pin_check_due());
    assert_eq!(fresh.target(shared), Some(PinTarget::Shared));
    assert!(fresh.ids(&app, owner).eq([&shared]));
    std::fs::write(&file, b"[]")?;
    fresh.read_device(file).await?;
    assert!(!fresh.pin_check_due());
    Ok(())
}


