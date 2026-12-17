//! 文件访问安全边界加固回归测试：Windows 保留设备名变体拦截与设置持久化 `uu_engine` 往返。

use std::path::Path;

use nndesk_application::ports::storage::{AppSettings, SettingsStore};
use nndesk_domain::{UuEngineConfig, UuEnginePreset};
use nndesk_infrastructure::{
    DataDirLayout, FileAccessOperation, FileSessionTrust, HostFileAccessGuard,
    HostFileAccessPolicy, TomlSettingsStore,
};
use tempfile::tempdir;

#[test]
fn file_guard_blocks_windows_reserved_device_names_and_variants() {
    let dir = tempdir().expect("tempdir");
    let guard = HostFileAccessGuard::with_policy(HostFileAccessPolicy {
        forbidden_roots: Vec::new(),
        allowed_roots: Some(vec![dir.path().to_path_buf()]),
        session_trust: FileSessionTrust::TrustedOwner,
        allow_assist_file_transfer: true,
    });

    #[cfg(windows)]
    for bad in ["CON", "CON .txt", "NUL.json", "aux.log", "COM1.dat", "LPT9"] {
        let candidate = dir.path().join(bad);
        assert!(
            guard
                .authorize(Path::new(&candidate), FileAccessOperation::WriteUpload)
                .is_err(),
            "reserved device name `{bad}` must be blocked"
        );
    }

    // 正常文件名应当通过
    let good = dir.path().join("normal_report.txt");
    assert!(
        guard
            .authorize(&good, FileAccessOperation::WriteUpload)
            .is_ok()
    );
}

#[tokio::test]
async fn settings_store_persists_and_reloads_uu_engine_switches_with_v1_compat() {
    let dir = tempdir().expect("tempdir");
    let layout = DataDirLayout::from_root(dir.path()).expect("layout");
    let store = TomlSettingsStore::from_layout(&layout);

    let mut cfg = AppSettings::default();
    cfg.uu_engine.apply_preset(UuEnginePreset::WeakNetQos);
    cfg.uu_engine.qos_multi_src_port = true;
    cfg.uu_engine.preset = UuEnginePreset::Custom;

    let saved = store
        .save_if_revision_matches(&cfg, 0)
        .await
        .expect("save settings with uu_engine");
    assert_eq!(saved.revision, 1);

    let reloaded = store.load().await.expect("reload settings");
    assert_eq!(reloaded.uu_engine, cfg.uu_engine);
    assert!(reloaded.uu_engine.effective_qos_port_scanner());
    assert!(reloaded.uu_engine.effective_qos_multi_src_port());
    assert!(reloaded.uu_engine.effective_adaptive_rs_fec());

    // 验证旧版 settings.toml（不含 uu_engine 字段）向后兼容并回落默认均衡配置
    let raw = std::fs::read_to_string(layout.settings_path()).expect("read toml");
    let legacy_raw = raw
        .split("[uu_engine]")
        .next()
        .expect("strip uu_engine section");
    std::fs::write(layout.settings_path(), legacy_raw).expect("write legacy toml");

    let legacy_loaded = store
        .load()
        .await
        .expect("load legacy toml without uu_engine");
    assert_eq!(legacy_loaded.uu_engine, UuEngineConfig::balanced());
}
