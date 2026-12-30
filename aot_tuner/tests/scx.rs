use aot_tuner::scx::*;

#[test]
fn mode_numbers_match_dbus_contract() {
    assert_eq!(ScxMode::Auto.as_u32(), 0);
    assert_eq!(ScxMode::Gaming.as_u32(), 1);
    assert_eq!(ScxMode::PowerSave.as_u32(), 2);
    assert_eq!(ScxMode::LowLatency.as_u32(), 3);
    assert_eq!(ScxMode::Server.as_u32(), 4);
    for value in 0..=4 {
        let mode = ScxMode::from_u32(value).expect("valid mode");
        assert_eq!(mode.as_u32(), value);
    }
    assert_eq!(ScxMode::from_u32(99), None);
    assert_eq!(ScxMode::LowLatency.to_string(), "LowLatency (3)");
}

#[test]
fn dbus_contract_constants_match_scx_loader() {
    assert_eq!(SCX_BUS_NAME, "org.scx.Loader");
    assert_eq!(SCX_OBJECT_PATH, "/org/scx/Loader");
    assert_eq!(SCX_INTERFACE, "org.scx.Loader");
}

#[test]
fn mock_records_calls_and_updates_state() {
    let mut control = MockScxControl::available();
    control
        .start_scheduler("scx_lavd", ScxMode::Gaming)
        .expect("available");
    assert_eq!(control.current_scheduler().expect("query"), Some("scx_lavd".to_string()));

    control
        .switch_scheduler("scx_bpfland", ScxMode::Auto)
        .expect("available");
    control
        .switch_scheduler_with_args("scx_bpfland", &["-m".to_string(), "performance".to_string()])
        .expect("available");
    control.stop_scheduler().expect("available");
    assert_eq!(control.current_scheduler().expect("query"), None);

    control.restore_default().expect("available");
    assert_eq!(
        control.calls,
        vec![
            "StartScheduler(scx_lavd,1)",
            "SwitchScheduler(scx_bpfland,0)",
            "SwitchSchedulerWithArgs(scx_bpfland,-m,performance)",
            "StopScheduler()",
            "RestoreDefault()"
        ]
    );
    assert_eq!(
        control.supported_schedulers().expect("available"),
        vec!["scx_lavd", "scx_bpfland", "scx_rusty"]
    );
}

#[test]
fn offline_mock_returns_unavailable_without_recording_calls() {
    let mut control = MockScxControl::unavailable();
    let err = control
        .start_scheduler("scx_lavd", ScxMode::Auto)
        .expect_err("offline");
    assert!(matches!(err, ScxError::Unavailable(_)));
    assert!(control.calls.is_empty());
    assert!(control.current_scheduler().is_err());
    assert!(control.supported_schedulers().is_err());
    assert!(control.start_scheduler_with_args("scx_lavd", &[]).is_err());
    assert!(control.switch_scheduler("scx_lavd", ScxMode::Auto).is_err());
    assert!(control.switch_scheduler_with_args("scx_lavd", &[]).is_err());
    assert!(control.stop_scheduler().is_err());
    assert!(control.restore_default().is_err());
}
