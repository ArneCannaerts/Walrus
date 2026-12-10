//! A real panic, caught, must leave a report behind.

#[test]
fn a_panic_writes_a_report_with_its_message_place_and_thread() {
    let dir = std::env::temp_dir().join(format!("walrus-diag-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    walrus_diag::Reporter { program: "walrus-test", version: "9.9.9", dir: dir.clone(), log: None }.install();
    let handle = std::thread::Builder::new().name("worker".into()).spawn(|| panic!("the wheel came off")).unwrap();
    assert!(handle.join().is_err());
    let reports = walrus_diag::list(&dir);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].summary, "the wheel came off");
    let text = std::fs::read_to_string(&reports[0].file).unwrap();
    assert!(text.contains("walrus-test 9.9.9") && text.contains("thread: worker") && text.contains("hook.rs"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
