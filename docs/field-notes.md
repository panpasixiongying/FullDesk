[← FullDesk 首页](../README.md)

# 第 14 帧，猫抓到了光标

*FullDesk 开发手记 · 2026 年 12 月 16–17 日*

**00:07:17**　两台电脑正在联调。目标帧率设成了 90，屏幕上的数字却长时间停在 **28.0 fps**。

**00:16:11**　切了一次编码器。数字马上跳回 **64–84 fps**。

这两行记录来自同一次旧版会话。切换编码器还有一个不显眼的副作用，它会清空接收端用来回报进度的那本账。我们决定先把账算一遍。

## 画面到了，队列里还有谁？

借封面那只猫，重演回归测试里的五个包。先读完第 10、11 帧，再一口气送进第 12、13、14 帧。

![五格像素画。猫发现光标、抬爪、蓄力、跳起，最后扑到光标。第 10 和 11 包被读取却没有输出画面，第 12 和 13 包可以被合并跳过，第 14 包是关键帧。](showcase/frame-14.png)

**第 10、11 帧。** 测试里的解码器读完了两个包，两次都返回 `Ok(None)`。这很正常，解码器可以先收下数据，等凑齐所需的信息再输出画面。

**第 12、13 帧。** 猫准备起跳。假如这两帧还在排队时，第 14 帧已经到了，解码线程可以跳过它们。第 14 帧是能独立解码的关键帧，足够把画面带回现在。

**第 14 帧。** 猫抓到了光标。假设前两包已读、中间两包已丢、最后一包已解完，此刻应该还有几个包在等？

**零个。** 旧算法从已提交数量里减去成功出图和报错的次数。按上图这条路径，五个包只减掉一个，账上还挂着四个。接收端一直告诉对面「我忙不过来了」，发送端就一直放慢脚步。现场记录里，它跳过了大约三分之二的帧。

现在，解码线程分别记录「手上还有几个包」和「最近解出了哪一帧」。消费完一个包，或者合并队列时丢弃一个包，都要减掉一笔。第 14 帧出图和队列归零，各有一条独立的断言。

<details>
<summary>复跑时，我们又遇到了一个 1</summary>

在一轮 100 次重复测试里，有 4 次已经解出了第 14 帧，待处理数却停在 1。沿着 `try_submit_encoded` 往下看，会发现发送线程先把包送进通道，再把计数加一。解码线程有机会抢先取走这个包，在计数还为零时扣减。等发送线程回来补上那一笔，队列早就空了。

我们在独立副本里换了顺序，先预留一个计数，投递失败再退回。又跑了 100 次，有 99 次通过。剩下那次连第 14 帧都没解出来，失败的位置换了。

这回要查的是测试本身。它每次睡 25 毫秒，就假定解码线程已经吃掉了上一个包。把固定等待换成线程间的确认信号，测试就能明确安排好第 12、13、14 包同时排队。解码器依次读到 10、11、14，另外两包由队列合并丢弃。这个副本连续 100 次都通过了。

下面的命令可以检查当前检出版本。上述结果来自本机模拟解码器，持续帧率还需要回到双机环境测量。

```sh
cd client
cargo test --locked -p nndesk-media --test uipi_and_decoder_silent_stall viewer_pending_decode_packets_returns_to_zero_after_none_and_idr_coalesce
```

计数在 `crates/media/src/pipeline/viewer_runner.rs`，合并逻辑在同目录的 `viewer_codec_switch.rs`，发送给另一台电脑的回执在 `crates/nndesk-desktop/src/viewer_pumps.rs`。

</details>

## 如果两台电脑都很有礼貌

> 发送端在等「我处理完了」。
>
> 接收端在等下一帧，好顺便捎一句「我处理完了」。

前一晚，我们刚碰到过这种互等。队列明明已经空了，桌面却可能一直停到 800 毫秒的看门狗请求新关键帧。

现在只要上报过积压，接收端在等新帧的间隙就会每隔 25 毫秒检查一次，排空后主动补发回执。回执也可能在路上丢失，所以发送端给这条拥塞反馈设了 250 毫秒的有效期。Windows 编码路径最多连续跳过两帧，距上次发帧达到 65 毫秒时也会放行下一帧试探。

这三个时间分别管复查、过期和跳帧。它们都能在本地测试，真正从按下鼠标到看见响应还要经过网络和显示器。

## 每隔五秒，谁碰了一下屏幕？

另一次排查里，一台机器累计记录了 **11,188 次** Windows 桌面采集错误。最奇怪的是，重启 FullDesk 后，错误仍然踩着原来那只钟，每隔五秒准时出现。

于是我们另起一个小进程，直接调用 Windows 的桌面复制接口。到了那个时间点，它也失去了画面。再把时间戳对齐，外部虚拟显示服务恰好在同一时刻执行周期任务。

这时该问的是，屏幕本身变了吗？如果显示器、边界、旋转和输入桌面都没变，FullDesk 可以保留显卡设备与纹理缓存，只换掉失效的复制会话，立刻再取一次画面。遇到锁屏、拔屏或分辨率变化，仍走完整恢复流程。

现场的一次独立测量里，重建复制会话用了 **1.97 毫秒**，从开始重建到取回第一帧共 **2.66 毫秒**。计时到本机拿回画面为止。

## 我只画了一笔，怎么会有两条线？

想象一下，你正在帮朋友找「保存」。你圈了一次，他看到一个圈，你却看到了两个。

一条线是你拖动鼠标时，本机为了跟手画的预览。另一条是朋友那台 Windows 电脑画好以后，跟着视频回来的。只要窗口留了黑边，或者多块屏幕的坐标原点有差异，两条线就会错开。

现在两台电脑在你**松开鼠标**时交接。拖动时看本地预览，松手后看对方传回来的笔迹。落笔位置按视频真正占据的矩形换算，黑边留在画布外。这样，你看到的那个圈也出现在朋友的屏幕上。

## 截图和 Ctrl+V，谁先到？

旧版处理一张 1080p 截图时，光是压成 PNG 就可能超过粘贴前预留的 80 毫秒。你明明先截了图，远端却可能先收到粘贴键。

我们把第一次编码改成快速无损压缩，把同步预算调到 250 毫秒。即使等到超时，下一轮同步仍有机会把图送过去。

还有道小测试。把**同一张图发三遍**，应该写几次剪贴板？

| 这时发生了什么 | 剪贴板序号 | 累计写入 |
| --- | --- | --- |
| 远端第一次发来截图 | 101 | 1 次 |
| 同一张截图又到了，本机剪贴板没动过 | 101 | 1 次 |
| 本机刚复制了别的内容，远端又发来原图 | 102 | 2 次 |

最后一次必须写。只看图片摘要，会把你真正需要的那次复制也一起略过。

## 好了，刚才那一步能再放大一点吗？

以前，一段 1920 × 1080 的教程视频，光是为了给装饰边框腾位置，就先把桌面缩到了 1776 × 972。观众还没点放大，代码里的小字已经糊过一次了。

现在默认关掉装饰边框，输入输出同尺寸的全景按 1:1 复制。需要看清鼠标附近的内容时，默认放大到 1.5 倍。录制中可以按 `Alt+Z` 切换特写。

最方便的是录完之后。保留了全景原片，就能在「镜头放大时间轴」找到那几秒，改掉倍率或撤掉特写，再导出 MP4。朋友已经把窗口关了，你也能把刚才那一步重新剪给他看。

我们用 FullDesk 做了一个小例子。手机上要点电脑的右键，只需要三张图。[看这份图文教程](showcase/touchpad.md) · [看完整演示长图](showcase/touchpad.png)

<details>
<summary>在 Windows 上复查文中的其他细节</summary>

在完整仓库的 `client/` 目录执行。测试覆盖跳帧和反馈过期策略、采集恢复条件、白板笔迹状态、剪贴板写入与时间轴重渲染。双机多屏的实际落笔位置和端到端耗时需要实机观察。

```sh
cargo test --locked -p nndesk-media --test win_hevc_d3d11va_and_lifecycle bounded_backpressure_skip_never_starves_probe_frames
cargo test --locked -p nndesk-transport --test frame_ack_backpressure backpressure_hub_viewer_lag_ttl_self_heals_without_recovery_packet
cargo test --locked -p nndesk-media --test win_desktop_wake_and_recovery seamless_duplication_rebuild_only_allows_unchanged_topology_and_desktop dxgi_contention_tracker_reports_sustained_5s_contention_with_cooldown
cargo test --locked -p nndesk-infrastructure --test phase3_whiteboard_uia_gamepad host_whiteboard_overlay_model_tracks_strokes_undo_and_clear
cargo test --locked -p nndesk-infrastructure --test clipboard_image_fixes trim_png_trailing_bytes_strips_win32_hglobal_zero_padding remote_image_write_marks_own_sequence_and_skips_redundant_identical_rewrite sync_before_paste_timeout_does_not_swallow_image_for_subsequent_poll
cargo test --locked -p nndesk-domain --test tutorial_auto_zoom_camera manual_hotkey_and_smart_auto_timeline_script_replay_work
cargo test --locked -p nndesk-media --test mp4_autozoom_recorder timeline_rerender_rebuilds_crisp_mp4_from_panoramic_raw_source
```

</details>

[回到 FullDesk 首页](../README.md)
