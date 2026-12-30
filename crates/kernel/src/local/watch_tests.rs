use super::*;

fn heard(watch: &Watch) -> Now {
    *watch.now()
}

#[tokio::test]
async fn a_stop_ends_a_look_at_once_and_never_a_deletion() {
    let watch = Watch::alone();
    let looking = tokio::spawn({
        let watch = watch.clone();
        async move { watch.until_stopped(std::future::pending::<()>()).await }
    });
    // Before it began to wait or after: both count.
    tokio::task::yield_now().await;
    watch.cancel();
    assert_eq!(tokio::time::timeout(Duration::from_secs(60), looking).await.unwrap().unwrap(), None);
    assert_eq!(watch.until_stopped(async { 1 }).await, None);
    assert!(!watch.begins(Some(1)) && !watch.saw());

    let watch = Watch::alone();
    assert!(watch.begins(Some(1)));
    watch.cancel();
    assert!(!watch.is_cancelled());
    assert_eq!(watch.until_stopped(async { 1 }).await, Some(1));
}

// The copy gets its name back right after a stop, which Windows refuses while a thread still reads in it.
#[tokio::test]
async fn whoever_reads_is_waited_for_after_a_stop() {
    let watch = Watch::alone();
    let (inside, begun) = tokio::sync::oneshot::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let looking = tokio::spawn({
        let watch = watch.clone();
        async move {
            let reads = watch.blocking(move |_| {
                inside.send(()).unwrap();
                let _ = wait.recv();
            });
            watch.until_stopped(reads).await
        }
    });
    begun.await.unwrap();
    watch.cancel();
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(!looking.is_finished(), "it did not wait for the reader");
    go.send(()).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(60), looking).await.unwrap().unwrap().is_none());
}

#[test]
fn how_far_it_is_is_told_of_the_look_and_of_what_is_left() {
    let watch = Watch::alone();
    (0..3).for_each(|_| assert!(watch.saw()));
    watch.again();
    assert_eq!((heard(&watch), watch.files.load(Ordering::Relaxed)), (Now { step: Step::Looking, total: Some(3) }, 0));
    assert!(watch.begins(Some(5)));
    watch.left(4);
    assert_eq!((heard(&watch), watch.files.load(Ordering::Relaxed)), (Now { step: Step::Deleting, total: Some(5) }, 1));
    // Goes on with one from an earlier start: how much there is is known by the first count.
    let resumed = Watch::alone();
    assert!(resumed.begins(None));
    resumed.left(7);
    resumed.left(2);
    assert_eq!((heard(&resumed).total, resumed.files.load(Ordering::Relaxed)), (Some(7), 5));
}
