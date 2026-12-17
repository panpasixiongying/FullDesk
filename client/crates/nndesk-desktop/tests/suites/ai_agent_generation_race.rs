//! AI 控屏任务代次隔离回归测试（外置挂载至 `ai_agent_runner.rs`）：
//! 验证旧任务 A 滞后收尾（`finish_completed` / `finish_failed` / `trip_human_kill` / `cleanup_task_state`）
//! 绝不能覆盖或清空新任务 B 的急停令牌、待确认通道与运行状态。

use super::*;

#[test]
fn stale_task_teardown_cannot_clobber_newer_task_cancel_or_confirm() {
    let svc = AiAgentService::new();
    let cancel_a = CancellationToken::new();
    let cancel_b = CancellationToken::new();
    let (tx_b, mut rx_b) = oneshot::channel();

    // 模拟任务 B（generation = 2）已经接管并进入 AwaitingConfirm
    {
        let mut guard = svc.state.lock().unwrap();
        guard.task_generation = 2;
        guard.phase = AiAgentPhase::AwaitingConfirm;
        guard.cancel = Some(cancel_b.clone());
        guard.pending_confirm = Some(AiAgentPendingConfirm {
            confirm_id: "confirm-b".to_owned(),
            action_summary: "点击确认按钮".to_owned(),
            reason: "高危操作测试".to_owned(),
            preview_coords: Some((100, 200)),
            element_label: Some("确认".to_owned()),
        });
        guard.confirm_tx = Some(("confirm-b".to_owned(), tx_b));
    }

    // 模拟已过期的旧任务 A（generation = 1）延迟触发全套收尾
    svc.set_phase(1, AiAgentPhase::Executing);
    svc.push_step(
        1,
        AiAgentStepRecord {
            step_index: 1,
            action_summary: "stale".to_owned(),
            detail: "stale".to_owned(),
            status: AiAgentStepStatus::Executed,
            risk_note: None,
            preview_coords: None,
            element_label: None,
            timestamp_ms: 0,
        },
    );
    svc.finish_completed(1, "stale done".to_owned());
    svc.finish_failed(1, "stale err".to_owned());
    svc.trip_human_kill(1, &cancel_a, "stale kill");
    svc.cleanup_task_state(1, Some(Uuid::new_v4()));

    // 验证任务 B 全部状态与通道纹丝不动
    assert!(cancel_a.is_cancelled(), "旧任务自身令牌仍应被取消");
    assert!(!cancel_b.is_cancelled(), "旧任务绝不能取消新任务的急停令牌");
    let guard = svc.state.lock().unwrap();
    assert_eq!(guard.phase, AiAgentPhase::AwaitingConfirm);
    assert!(guard.steps.is_empty(), "旧任务步骤不得混入新任务历史");
    assert!(guard.summary.is_none());
    assert!(guard.error.is_none());
    assert!(guard.cancel.is_some(), "新任务急停令牌不得被清空");
    assert!(guard.pending_confirm.is_some(), "新任务确认卡片不得被清空");
    assert!(guard.confirm_tx.is_some(), "新任务确认通道不得被清空");
    assert!(guard.last_recorded_tutorial_id.is_none());
    drop(guard);

    // 任务 B 的确认通道仍可正常放行
    let tx = svc.state.lock().unwrap().confirm_tx.take().unwrap().1;
    tx.send(true).expect("B confirm channel still open");
    assert_eq!(rx_b.try_recv(), Ok(true));
}
