//! NN 企业级增强引擎「一键深度链路体检」真实 OS Socket 实测集成测试。

use nndesk_domain::UuEngineConfig;
use nndesk_transport::run_deep_link_checkup;

#[tokio::test]
async fn deep_link_checkup_runs_real_4_socket_ecmp_and_12_bucket_size_sweep() {
    let report = run_deep_link_checkup("", &UuEngineConfig::balanced(), None).await;
    assert!(!report.is_live_remote_probe);
    assert_eq!(report.scorecard.drop_window.buckets.len(), 12);
    assert!(report.scorecard.drop_window.probed);
    assert!(report.scorecard.drop_window.effective_pmtu_bytes >= 1_200);
    assert_eq!(report.scorecard.ecmp_paths.len(), 4);
    assert!(report.scorecard.ecmp_paths.iter().all(|p| p.local_port > 0));
    assert!(report.scorecard.score >= 85);
    assert!(!report.recommendation_summary.is_empty());
    assert!(report.highlights.len() >= 3);
}
