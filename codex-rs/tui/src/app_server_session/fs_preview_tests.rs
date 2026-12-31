#![cfg(test)]

use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn snapshot_stops_at_the_first_byte_over_the_limit() -> Result<()> {
    let exact = tokio::io::repeat(0).take(MAX_SNAPSHOT_BYTES);
    assert_eq!(
        read_snapshot_bytes(exact).await?.len() as u64,
        MAX_SNAPSHOT_BYTES
    );

    let mut growing = tokio::io::repeat(0).take(MAX_SNAPSHOT_BYTES + 2);
    let error = read_snapshot_bytes(&mut growing).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<ManualOpen>(),
        Some(&ManualOpen::TooLarge)
    );
    assert_eq!(growing.limit(), 1);
    Ok(())
}

#[cfg(windows)]
#[tokio::test(start_paused = true)]
async fn windows_preview_pins_outlive_the_ui_timeout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("notes.txt");
    let moved = dir.path().join("moved.txt");
    std::fs::write(&path, "original")?;
    let uri = PathUri::from_host_native_path(&path)?;
    let file = LocalFile::inspect(&uri).await.expect("text file");
    let handles = file.pin_text_preview(&uri).await.expect("pinned file");
    let (release, pending) = tokio::sync::oneshot::channel();
    let (finished, result) = tokio::sync::oneshot::channel();
    let original = path.clone();
    let (tab, changes) = tokio::sync::watch::channel(());
    let preview = windows_preview::WindowsPreview::new(changes);
    let read = preview.read_pinned(handles, async move {
        pending.await?;
        let bytes = std::fs::read(original)?;
        finished.send(bytes.clone()).unwrap();
        Ok(bytes)
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), read)
            .await
            .is_err()
    );
    assert!(!preview.can_start());
    assert!(std::fs::rename(&path, &moved).is_err());
    release.send(()).unwrap();
    assert_eq!(result.await?, b"original");
    std::fs::rename(&path, &moved)?;
    assert!(preview.can_start());

    // A close after inspection but before the worker starts must skip dispatch.
    drop(tab);
    let error = preview
        .read_pinned(Vec::new(), async { panic!("closed tab sent a read") })
        .await
        .unwrap_err();
    assert!(error.is::<windows_preview::PreviewError>());
    Ok(())
}
