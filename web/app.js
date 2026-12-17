(() => {
  // 服务端启用 --stealth-knock-token 时，浏览器通过分享链接里的 knock 参数自动附带敲门头。
  const initialParams = new URLSearchParams(window.location.search);
  const KNOCK_TOKEN = (initialParams.get("knock") || "").trim();
  if (KNOCK_TOKEN) {
    const nativeFetch = window.fetch.bind(window);
    window.fetch = (input, init = {}) => {
      const headers = new Headers(init.headers || {});
      headers.set("X-NNDesk-Knock", KNOCK_TOKEN);
      return nativeFetch(input, { ...init, headers });
    };
  }
  const healthEl = document.getElementById("healthSummary");
  const relayEl = document.getElementById("relayList");
  const dotEl = document.getElementById("serverDot");
  const logEl = document.getElementById("eventLog");
  const assistBanner = document.getElementById("assistBanner");
  const assistInput = document.getElementById("assistCodeInput");
  const touchpad = document.getElementById("virtualTouchpad");
  const surface = document.getElementById("touchpadSurface");
  const coordsEl = document.getElementById("cursorCoords");
  const remoteStage = document.getElementById("remoteStage");
  const stageViewport = document.getElementById("stageViewport");
  const remoteVideo = document.getElementById("remoteVideo");
  const canvas = document.getElementById("whiteboardCanvas");
  const ctx = canvas.getContext("2d");
  const virtualCursor = document.getElementById("virtualCursor");
  const toastChip = document.getElementById("toastChip");

  const imeInput = document.getElementById("imeInput");
  const kbAccessoryBar = document.getElementById("kbAccessoryBar");
  const btnZoomCycle = document.getElementById("btnZoomCycle");
  const chkAutoFocusZoom = document.getElementById("chkAutoFocusZoom");

  const fabOrb = document.getElementById("fabOrb");
  const fabMenu = document.getElementById("fabMenu");
  const connectDrawer = document.getElementById("connectDrawer");
  const portForwardDrawer = document.getElementById("portForwardDrawer");

  const p2pBadge = document.getElementById("btnP2pBadge");
  const p2pLabel = document.getElementById("p2pLabel");
  const p2pDetail = document.getElementById("p2pDetail");
  const btnTopMic = document.getElementById("btnTopMic");
  const menuMic = document.getElementById("menuMic");
  const menuWinSticky = document.getElementById("menuWinSticky");
  const menuShortcutStrip = document.getElementById("menuShortcutStrip");
  const menuZoom = document.getElementById("menuZoom");
  const menuImmersive = document.getElementById("menuImmersive");
  const menuTouchpad = document.getElementById("menuTouchpad");
  const menuWhiteboard = document.getElementById("menuWhiteboard");

  // 多组国内外低延迟 STUN 服务器，保障跨网 P2P 穿透成功率
  const ICE_SERVERS = [
    { urls: "stun:stun.miwifi.com:3478" },
    { urls: "stun:stun.qq.com:3478" },
    { urls: "stun:stun.cloudflare.com:3478" },
    { urls: "stun:stun.l.google.com:19302" },
  ];

  let cursor = { x: 0.5, y: 0.5 };
  let lastTouch = null;
  let whiteboardOn = false;
  let drawing = false;
  let activeRoom = null;
  let peerConn = null;
  let ctrlChannel = null;
  let screenChannel = null;
  let screenBuffer = [];
  let screenExpected = 0;
  let screenReceived = 0;
  let screenObjectUrl = null;
  let viewerSignalToken = "";
  let pollAbort = null;
  let lastSignalSeq = 0;
  let statsTimer = null;

  // 键盘避让与画面聚焦放大状态
  let keyboardOpen = false;
  let shortcutStripPinned = false;
  let immersiveMode = false;
  let zoomLevel = 1.0;
  let preKeyboardZoom = 1.0;
  let panOffset = { x: 0, y: 0 };
  let isComposing = false;
  let toastTimer = null;
  let orbIdleTimer = null;

  // 粘滞修饰键（支持移动端 Win+D / Win+E / Win+R / Ctrl+X / Alt+Tab）
  const stickyMods = { meta: false, ctrl: false, alt: false };

  // 麦克风双向语音状态
  let micEnabled = false;
  let micStream = null;
  let micSender = null;

  // 端口映射规则（本地持久化 + 经 nndesk-ctrl 实时同步）
  const PF_STORAGE_KEY = "nndesk_pro_web_pf_rules_v1";
  let pfRules = loadPortForwardRules();

  function loadPortForwardRules() {
    try {
      const raw = localStorage.getItem(PF_STORAGE_KEY);
      const parsed = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed) ? parsed : [];
    } catch (_) {
      return [];
    }
  }

  function savePortForwardRules() {
    try {
      localStorage.setItem(PF_STORAGE_KEY, JSON.stringify(pfRules));
    } catch (_) {}
  }

  function showToast(msg) {
    const ts = new Date().toLocaleTimeString();
    if (logEl) logEl.textContent = `[${ts}] ${msg}`;
    if (!toastChip) return;
    toastChip.textContent = msg;
    toastChip.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastChip.classList.add("hidden"), 2600);
  }

  function bumpOrbActivity() {
    fabOrb.classList.remove("idle");
    clearTimeout(orbIdleTimer);
    orbIdleTimer = setTimeout(() => {
      if (fabMenu.classList.contains("hidden")) {
        fabOrb.classList.add("idle");
      }
    }, 3000);
  }

  function sendCtrl(payload) {
    if (ctrlChannel && ctrlChannel.readyState === "open") {
      ctrlChannel.send(JSON.stringify(payload));
      return true;
    }
    return false;
  }

  function activeModifiersObject(extra = {}) {
    return {
      meta: Boolean(stickyMods.meta || extra.meta),
      ctrl: Boolean(stickyMods.ctrl || extra.ctrl),
      alt: Boolean(stickyMods.alt || extra.alt),
      shift: Boolean(extra.shift),
    };
  }

  function syncStickyUi() {
    document.getElementById("akWin")?.classList.toggle("sticky-on", stickyMods.meta);
    document.getElementById("akCtrl")?.classList.toggle("sticky-on", stickyMods.ctrl);
    document.getElementById("akAlt")?.classList.toggle("sticky-on", stickyMods.alt);
    menuWinSticky?.classList.toggle("active", stickyMods.meta);
  }

  function clearStickyMods() {
    if (!stickyMods.meta && !stickyMods.ctrl && !stickyMods.alt) return;
    stickyMods.meta = false;
    stickyMods.ctrl = false;
    stickyMods.alt = false;
    syncStickyUi();
  }

  function sendComboOrKey(keyLabel) {
    const sent = sendCtrl({
      type: "combo_key",
      key: keyLabel,
      modifiers: activeModifiersObject(),
    });
    clearStickyMods();
    showToast(sent ? `已发送按键：${keyLabel}` : `按键已排队（待建链）：${keyLabel}`);
  }

  function syncAccessoryBarVisibility() {
    const show = keyboardOpen || shortcutStripPinned;
    kbAccessoryBar.classList.toggle("hidden", !show);
    menuShortcutStrip?.classList.toggle("active", shortcutStripPinned);
  }

  function updateCursorIndicator() {
    virtualCursor.style.left = `${cursor.x * 100}%`;
    virtualCursor.style.top = `${cursor.y * 100}%`;
    coordsEl.textContent = `x: ${cursor.x.toFixed(2)}, y: ${cursor.y.toFixed(2)}`;
  }

  // 根据当前缩放倍率与光标聚焦点更新画面平移变换，确保弹出键盘时聚焦在输入框附近
  function applyViewportTransform(focusCursor = false) {
    const rect = remoteStage.getBoundingClientRect();
    const w = Math.max(1, rect.width);
    const h = Math.max(1, rect.height);
    if (zoomLevel <= 1.01) {
      zoomLevel = 1.0;
      panOffset = { x: 0, y: 0 };
      stageViewport.style.transform = "translate3d(0, 0, 0) scale(1)";
    } else {
      if (focusCursor) {
        // 将当前光标坐标居中放置于键盘上方可见区域中央
        panOffset.x = w * 0.5 - cursor.x * w * zoomLevel;
        panOffset.y = h * 0.5 - cursor.y * h * zoomLevel;
      }
      const minX = w - w * zoomLevel;
      const minY = h - h * zoomLevel;
      panOffset.x = Math.min(0, Math.max(minX, panOffset.x));
      panOffset.y = Math.min(0, Math.max(minY, panOffset.y));
      stageViewport.style.transform = `translate3d(${panOffset.x.toFixed(1)}px, ${panOffset.y.toFixed(1)}px, 0) scale(${zoomLevel})`;
    }
    const label = `${zoomLevel.toFixed(1)}×`;
    if (btnZoomCycle) btnZoomCycle.textContent = label;
    if (menuZoom) menuZoom.textContent = `🔍 缩放 ${label}`;
  }

  function cycleZoomLevel() {
    if (zoomLevel < 1.5) zoomLevel = 2.0;
    else if (zoomLevel < 2.3) zoomLevel = 2.6;
    else zoomLevel = 1.0;
    applyViewportTransform(true);
    showToast(zoomLevel > 1 ? `已切换聚焦放大 ${zoomLevel.toFixed(1)}×（单指拖动可平移视角）` : "已恢复 1.0× 全景视野");
  }

  // 核心：visualViewport 键盘感知适配（精准锁死在软键盘上方，绝不遮挡画面）
  function syncVisualViewport() {
    const vv = window.visualViewport;
    const vh = vv ? vv.height : window.innerHeight;
    const vt = vv ? vv.offsetTop : 0;
    document.documentElement.style.setProperty("--vvh", `${Math.round(vh)}px`);
    document.documentElement.style.setProperty("--vvt", `${Math.round(vt)}px`);

    const heightDrop = window.innerHeight - vh;
    const detectedKb = document.activeElement === imeInput || heightDrop > 130;
    if (detectedKb !== keyboardOpen) {
      setKeyboardOpenState(detectedKb);
    }
    resizeCanvas();
    applyViewportTransform(false);
  }

  function setKeyboardOpenState(open) {
    keyboardOpen = open;
    document.body.classList.toggle("kb-open", open);
    syncAccessoryBarVisibility();
    if (open) {
      fabMenu.classList.add("hidden");
      closeAllDrawers();
      preKeyboardZoom = zoomLevel;
      if (chkAutoFocusZoom?.checked && zoomLevel <= 1.01) {
        zoomLevel = 2.0;
      }
      requestAnimationFrame(() => {
        resizeCanvas();
        applyViewportTransform(true);
      });
    } else {
      zoomLevel = preKeyboardZoom;
      requestAnimationFrame(() => {
        resizeCanvas();
        applyViewportTransform(false);
      });
    }
  }

  function openSoftKeyboard() {
    fabMenu.classList.add("hidden");
    closeAllDrawers();
    imeInput.value = "";
    imeInput.focus({ preventScroll: true });
    setKeyboardOpenState(true);
    showToast("键盘已呼出 · 自动聚焦光标处，单指拖动画布可微调视角");
  }

  function closeSoftKeyboard() {
    imeInput.blur();
    setKeyboardOpenState(false);
  }

  if (window.visualViewport) {
    window.visualViewport.addEventListener("resize", syncVisualViewport);
    window.visualViewport.addEventListener("scroll", syncVisualViewport);
  }
  window.addEventListener("resize", syncVisualViewport);
  imeInput.addEventListener("blur", () => {
    // 允许点击 34px 扩展键条时不闪烁关闭键盘，稍延后检查焦点
    setTimeout(() => {
      if (document.activeElement !== imeInput) {
        const vv = window.visualViewport;
        const shrunk = vv && window.innerHeight - vv.height > 130;
        if (!shrunk) setKeyboardOpenState(false);
      }
    }, 120);
  });

  // 真实 IME 中文/英文/Emoji/粘滞修饰键输入转发
  imeInput.addEventListener("compositionstart", () => { isComposing = true; });
  imeInput.addEventListener("compositionend", (e) => {
    isComposing = false;
    const text = e.data || imeInput.value;
    if (text) {
      sendCtrl({ type: "unicode_text", text });
    }
    imeInput.value = "";
  });
  imeInput.addEventListener("input", () => {
    if (isComposing) return;
    const text = imeInput.value;
    if (!text) return;
    imeInput.value = "";
    if (text.length === 1 && (stickyMods.meta || stickyMods.ctrl || stickyMods.alt)) {
      const mods = activeModifiersObject();
      const parts = [];
      if (mods.ctrl) parts.push("Ctrl");
      if (mods.alt) parts.push("Alt");
      if (mods.meta) parts.push("Win");
      parts.push(text.toUpperCase());
      sendComboOrKey(parts.join("+"));
    } else {
      sendCtrl({ type: "unicode_text", text });
    }
  });
  imeInput.addEventListener("keydown", (e) => {
    if (isComposing) return;
    if (["Backspace", "Enter", "Tab", "Escape", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) {
      e.preventDefault();
      sendCtrl({ type: "key", code: e.code, key: e.key, state: "tap", modifiers: activeModifiersObject(e) });
      clearStickyMods();
    }
  });

  // 桌面浏览器外接物理键盘：拦截原生 Win (MetaLeft/MetaRight) 与组合键直传远端
  window.addEventListener("keydown", (e) => {
    const tag = document.activeElement?.tagName;
    if (tag === "INPUT" || document.activeElement === imeInput) return;
    if (!activeRoom && document.activeElement !== remoteStage) return;

    if (e.code === "MetaLeft" || e.code === "MetaRight" || e.metaKey) {
      e.preventDefault();
      sendCtrl({
        type: "key",
        code: e.code,
        key: e.key,
        state: "down",
        modifiers: { meta: true, ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey },
      });
    }
  });
  window.addEventListener("keyup", (e) => {
    const tag = document.activeElement?.tagName;
    if (tag === "INPUT" || document.activeElement === imeInput) return;
    if (!activeRoom && document.activeElement !== remoteStage) return;

    if (e.code === "MetaLeft" || e.code === "MetaRight") {
      e.preventDefault();
      sendCtrl({
        type: "key",
        code: e.code,
        key: e.key,
        state: "up",
        modifiers: { meta: false, ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey },
      });
    }
  });

  // WebRTC 信令、P2P 路径实时监测与麦克风上行推流
  async function postSignal(room, kind, payload) {
    const body = { role: "viewer", kind, payload };
    if (viewerSignalToken) body.token = viewerSignalToken;
    await fetch(`/api/v1/webrtc/signal/${encodeURIComponent(room)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  }

  function handleScreenChunk(data) {
    if (!(data instanceof ArrayBuffer) || data.byteLength <= 4) return;
    const total = new DataView(data).getUint32(0);
    if (screenBuffer.length === 0) {
      screenExpected = total;
      screenReceived = 0;
    }
    if (total !== screenExpected || total > 2 * 1024 * 1024) {
      screenBuffer = [];
      screenExpected = 0;
      screenReceived = 0;
      return;
    }
    screenBuffer.push(new Uint8Array(data, 4));
    screenReceived += data.byteLength - 4;
    if (screenReceived < screenExpected) return;
    const blob = new Blob(screenBuffer, { type: "image/png" });
    const screenImg = document.getElementById("remoteScreenImg");
    if (screenObjectUrl) URL.revokeObjectURL(screenObjectUrl);
    screenObjectUrl = URL.createObjectURL(blob);
    if (screenImg) {
      screenImg.src = screenObjectUrl;
      screenImg.classList.remove("hidden");
    }
    if (remoteVideo) remoteVideo.style.visibility = "hidden";
    document.getElementById("stageHint")?.classList.add("hidden");
    closeAllDrawers();
    screenBuffer = [];
    screenExpected = 0;
    screenReceived = 0;
  }

  function updateP2pBadge(mode, text, detailText) {
    p2pBadge.classList.remove("direct", "relay");
    if (mode === "direct") p2pBadge.classList.add("direct");
    if (mode === "relay") p2pBadge.classList.add("relay");
    p2pLabel.textContent = text;
    if (p2pDetail && detailText) p2pDetail.textContent = detailText;
  }

  function startP2pStatsMonitor(pc) {
    clearInterval(statsTimer);
    statsTimer = setInterval(async () => {
      if (!pc || pc.connectionState === "closed") return;
      try {
        const stats = await pc.getStats();
        let selectedPair = null;
        const candidates = new Map();
        stats.forEach((report) => {
          if (report.type === "local-candidate" || report.type === "remote-candidate") {
            candidates.set(report.id, report);
          } else if (report.type === "candidate-pair" && (report.selected || report.state === "succeeded")) {
            if (!selectedPair || report.selected) selectedPair = report;
          }
        });
        if (!selectedPair) return;
        const local = candidates.get(selectedPair.localCandidateId);
        const remote = candidates.get(selectedPair.remoteCandidateId);
        const rttMs = selectedPair.currentRoundTripTime
          ? Math.round(selectedPair.currentRoundTripTime * 1000)
          : null;
        const rttSuffix = rttMs !== null ? ` · ${rttMs}ms` : "";
        const localType = local?.candidateType || "";
        const remoteType = remote?.candidateType || "";
        if (localType === "relay" || remoteType === "relay") {
          updateP2pBadge("relay", `中转${rttSuffix}`, `当前路径：加密中转 (${localType} → ${remoteType})${rttSuffix}`);
        } else if (localType === "host" && remoteType === "host") {
          updateP2pBadge("direct", `P2P 局域网${rttSuffix}`, `当前路径：P2P 局域网直连 (${local?.protocol || "udp"})${rttSuffix}`);
        } else {
          updateP2pBadge("direct", `P2P 直连${rttSuffix}`, `当前路径：P2P 穿透直连 (${localType} → ${remoteType})${rttSuffix}`);
        }
      } catch (_) {}
    }, 2000);
  }

  async function startWebRtcSession(roomCode, iceRestart = false) {
    if (!iceRestart) {
      if (pollAbort) pollAbort.abort();
      if (peerConn) {
        try { peerConn.close(); } catch (_) {}
      }
      activeRoom = roomCode;
      lastSignalSeq = 0;
      pollAbort = new AbortController();
    }

    if (typeof RTCPeerConnection === "undefined") {
      showToast("当前浏览器不支持 RTCPeerConnection");
      return;
    }

    let pc = peerConn;
    if (!iceRestart || !pc) {
      pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });
      peerConn = pc;
      screenBuffer = [];
      screenExpected = 0;
      screenReceived = 0;

      pc.ontrack = (ev) => {
        if (remoteVideo && ev.streams && ev.streams[0]) {
          remoteVideo.srcObject = ev.streams[0];
          document.getElementById("stageHint")?.classList.add("hidden");
          closeAllDrawers();
          showToast("远端音视频流已接通");
        }
      };

      const dc = pc.createDataChannel("nndesk-ctrl", { ordered: true });
      ctrlChannel = dc;
      dc.onopen = () => {
        showToast("WebRTC 控制通道就绪，已同步端口映射规则");
        for (const rule of pfRules) {
          if (rule.enabled) sendCtrl({ type: "port_forward_upsert", rule });
        }
      };
      dc.onclose = () => showToast("控制通道已断开");

      const sdc = pc.createDataChannel("nndesk-screen", { ordered: true });
      sdc.binaryType = "arraybuffer";
      screenChannel = sdc;
      sdc.onmessage = (ev) => handleScreenChunk(ev.data);

      pc.onicecandidate = (ev) => {
        if (ev.candidate && activeRoom === roomCode) {
          postSignal(roomCode, "ice", JSON.stringify(ev.candidate)).catch(() => {});
        }
      };
      pc.oniceconnectionstatechange = () => {
        if (pc.iceConnectionState === "checking") {
          updateP2pBadge("idle", "P2P 探测中…", "正在尝试多 STUN 打洞建立 P2P 直连…");
        } else if (pc.iceConnectionState === "failed") {
          updateP2pBadge("relay", "穿透受限", "ICE 穿透失败，可点击「重探 P2P」或检查中继节点");
        }
      };
      startP2pStatsMonitor(pc);
    }

    try {
      const offer = await pc.createOffer({ iceRestart });
      await pc.setLocalDescription(offer);
      await postSignal(roomCode, "offer", offer.sdp || "");
      updateP2pBadge("idle", iceRestart ? "重探 P2P…" : "握手中…", `已投递 WebRTC Offer（房间 ${roomCode.slice(0, 8)}…）`);
    } catch (err) {
      showToast(`建立连接失败：${err.message}`);
      return;
    }

    if (iceRestart) return;

    const signal = pollAbort.signal;
    (async () => {
      while (!signal.aborted && activeRoom === roomCode) {
        try {
          const res = await fetch(
            `/api/v1/webrtc/signal/${encodeURIComponent(roomCode)}?role=viewer&after=${lastSignalSeq}${viewerSignalToken ? `&token=${encodeURIComponent(viewerSignalToken)}` : ""}`,
            { signal },
          );
          if (!res.ok) break;
          const body = await res.json();
          for (const item of body.signals || []) {
            lastSignalSeq = Math.max(lastSignalSeq, item.seq || 0);
            if (item.kind === "answer") {
              await pc.setRemoteDescription({ type: "answer", sdp: item.payload });
              showToast("已收到被控端应答，正在升级 P2P 直连");
            } else if (item.kind === "ice") {
              await pc.addIceCandidate(JSON.parse(item.payload));
            } else if (item.kind === "bye") {
              showToast("被控端已结束会话");
              return;
            }
          }
        } catch (_) {
          if (signal.aborted) break;
          await new Promise((r) => setTimeout(r, 1200));
        }
      }
    })();
  }

  // 双向麦克风热开关
  function syncMicUi() {
    btnTopMic.classList.toggle("mic-on", micEnabled);
    btnTopMic.textContent = micEnabled ? "麦:开" : "麦";
    menuMic.classList.toggle("active", micEnabled);
    menuMic.textContent = micEnabled ? "🎙 麦:已开" : "🎙 麦克风";
    fabOrb.classList.toggle("mic-live", micEnabled);
  }

  async function toggleMicrophone() {
    if (micEnabled) {
      if (micStream) {
        micStream.getTracks().forEach((t) => t.stop());
        micStream = null;
      }
      if (micSender && peerConn) {
        try { await micSender.replaceTrack(null); } catch (_) {}
      }
      micEnabled = false;
      sendCtrl({ type: "mic_state", enabled: false });
      syncMicUi();
      showToast("已关闭双向麦克风");
      return;
    }

    if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      showToast("当前浏览器或非 HTTPS 环境无法调用麦克风，请使用 HTTPS 或 localhost 打开");
      return;
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
      micStream = stream;
      const track = stream.getAudioTracks()[0];
      if (peerConn && track) {
        if (micSender) {
          await micSender.replaceTrack(track);
        } else {
          micSender = peerConn.addTrack(track, stream);
        }
      }
      micEnabled = true;
      sendCtrl({ type: "mic_state", enabled: true });
      syncMicUi();
      showToast("双向麦克风已开启（回声消除已启用）");
    } catch (err) {
      showToast(`麦克风授权失败：${err.message || "用户拒绝或无设备"}`);
    }
  }

  // 端口映射抽屉渲染与管理
  function renderPortForwardList() {
    const listEl = document.getElementById("pfList");
    if (!listEl) return;
    if (pfRules.length === 0) {
      listEl.innerHTML = `<div class="hint">暂无端口映射规则，点击上方 SSH / RDP / HTTP 模板即可快速添加。</div>`;
      return;
    }
    listEl.innerHTML = "";
    for (const rule of pfRules) {
      const row = document.createElement("div");
      row.className = "pf-item";
      row.innerHTML = `
        <div class="pf-item-main">
          <strong>${escapeHtml(rule.name)}</strong>
          <span class="mono" style="color:var(--muted)">127.0.0.1:${rule.localPort} → ${escapeHtml(rule.remoteHost)}:${rule.remotePort}</span>
        </div>
        <div class="pf-item-actions">
          <button class="mini-btn" data-pf-toggle="${rule.id}">${rule.enabled ? "已启" : "已停"}</button>
          <button class="mini-btn" data-pf-del="${rule.id}">删</button>
        </div>
      `;
      listEl.appendChild(row);
    }
  }

  function escapeHtml(str) {
    return String(str).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }

  // 抽屉互斥开关（不遮挡左侧远端画面）
  function closeAllDrawers() {
    connectDrawer.classList.add("hidden");
    portForwardDrawer.classList.add("hidden");
  }
  function toggleDrawer(id) {
    const el = document.getElementById(id);
    const wasHidden = el.classList.contains("hidden");
    closeAllDrawers();
    fabMenu.classList.add("hidden");
    if (wasHidden) el.classList.remove("hidden");
  }

  function resizeCanvas() {
    const rect = remoteStage.getBoundingClientRect();
    canvas.width = Math.max(1, Math.floor(rect.width));
    canvas.height = Math.max(1, Math.floor(rect.height));
  }

  async function refreshStatus() {
    try {
      const [hRes, rRes] = await Promise.all([fetch("/api/v1/health"), fetch("/api/v1/relays")]);
      if (!hRes.ok) throw new Error(`HTTP ${hRes.status}`);
      const health = await hRes.json();
      const relays = rRes.ok ? await rRes.json() : { nodes: [] };
      dotEl.classList.add("ok");
      const ports = (health.qos_probe_ports || []).join(", ") || "未启用";
      healthEl.textContent = `状态：在线 · v${health.version} · QoS 端口 [${ports}]`;
      relayEl.innerHTML = "";
      for (const node of relays.nodes || []) {
        const div = document.createElement("div");
        div.className = "relay-item";
        div.innerHTML = `<span><strong>${escapeHtml(node.id)}</strong> · <span class="mono">${escapeHtml(node.url)}</span></span><span class="mono">${node.load_pct}%</span>`;
        relayEl.appendChild(div);
      }
    } catch (err) {
      dotEl.classList.remove("ok");
      healthEl.textContent = `服务端离线：${err.message}`;
    }
  }

  async function redeemAssist(code) {
    const clean = (code || "").trim();
    if (!clean) return;
    try {
      const res = await fetch(`/api/v1/assist-links/${encodeURIComponent(clean)}`);
      if (!res.ok) throw new Error("协助链接不存在、已过期或已核销");
      const data = await res.json();
      viewerSignalToken = data.viewer_signal_token || "";
      assistBanner.classList.remove("hidden");
      assistBanner.textContent = `已核销：${data.device_name}（${data.access_mode}）`;
      document.getElementById("stageHint")?.classList.add("hidden");
      closeAllDrawers();
      showToast(`正在直连「${data.device_name}」…`);
      startWebRtcSession(data.code, false);
    } catch (err) {
      assistBanner.classList.remove("hidden");
      assistBanner.textContent = err.message;
      showToast(err.message);
    }
  }

  // 直接在画布上的触控与单指平移（键盘弹起放大时单指拖动即平移视角，绝不收起键盘）
  let stagePointerDown = null;
  let stageDragged = false;
  let lastTapTime = 0;

  remoteStage.addEventListener("pointerdown", (e) => {
    fabMenu.classList.add("hidden");
    if (whiteboardOn) {
      drawing = true;
      const rect = canvas.getBoundingClientRect();
      ctx.strokeStyle = "#ff3b30";
      ctx.lineWidth = 3;
      ctx.lineCap = "round";
      ctx.beginPath();
      ctx.moveTo(e.clientX - rect.left, e.clientY - rect.top);
      return;
    }
    if (!keyboardOpen) remoteStage.focus({ preventScroll: true });
    stagePointerDown = { x: e.clientX, y: e.clientY, panX: panOffset.x, panY: panOffset.y };
    stageDragged = false;
    stageViewport.classList.add("dragging");
  });

  remoteStage.addEventListener("pointermove", (e) => {
    if (whiteboardOn && drawing) {
      const rect = canvas.getBoundingClientRect();
      const lx = e.clientX - rect.left;
      const ly = e.clientY - rect.top;
      ctx.lineTo(lx, ly);
      ctx.stroke();
      sendCtrl({
        type: "whiteboard_point",
        x_norm: Math.round((lx / Math.max(1, rect.width)) * 10000),
        y_norm: Math.round((ly / Math.max(1, rect.height)) * 10000),
      });
      return;
    }
    if (!stagePointerDown) return;
    const dx = e.clientX - stagePointerDown.x;
    const dy = e.clientY - stagePointerDown.y;
    if (Math.hypot(dx, dy) > 6) stageDragged = true;

    if (zoomLevel > 1.01 && stageDragged) {
      panOffset.x = stagePointerDown.panX + dx;
      panOffset.y = stagePointerDown.panY + dy;
      applyViewportTransform(false);
    } else if (stageDragged) {
      const rect = stageViewport.getBoundingClientRect();
      cursor.x = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
      cursor.y = Math.min(1, Math.max(0, (e.clientY - rect.top) / Math.max(1, rect.height)));
      virtualCursor.classList.remove("hidden");
      updateCursorIndicator();
      sendCtrl({ type: "mouse_move", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
    }
  });

  window.addEventListener("pointerup", (e) => {
    drawing = false;
    stageViewport.classList.remove("dragging");
    if (!stagePointerDown) return;
    const wasDragged = stageDragged;
    stagePointerDown = null;
    if (!wasDragged && !whiteboardOn) {
      const rect = stageViewport.getBoundingClientRect();
      if (e.clientX >= rect.left && e.clientX <= rect.right && e.clientY >= rect.top && e.clientY <= rect.bottom) {
        cursor.x = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
        cursor.y = Math.min(1, Math.max(0, (e.clientY - rect.top) / Math.max(1, rect.height)));
        virtualCursor.classList.remove("hidden");
        updateCursorIndicator();
        sendCtrl({ type: "mouse_click", button: "left", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
        const now = Date.now();
        if (now - lastTapTime < 280) {
          sendCtrl({ type: "mouse_click", button: "left", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
        }
        lastTapTime = now;
      }
    }
  });

  // 悬浮球可拖动贴边（避免挡住任何角落内容）
  let orbDrag = null;
  let orbMoved = false;
  fabOrb.addEventListener("pointerdown", (e) => {
    bumpOrbActivity();
    orbDrag = { x: e.clientX, y: e.clientY, rect: fabOrb.getBoundingClientRect() };
    orbMoved = false;
    fabOrb.setPointerCapture(e.pointerId);
  });
  fabOrb.addEventListener("pointermove", (e) => {
    if (!orbDrag) return;
    const dx = e.clientX - orbDrag.x;
    const dy = e.clientY - orbDrag.y;
    if (Math.hypot(dx, dy) > 6) orbMoved = true;
    if (!orbMoved) return;
    const nx = Math.min(window.innerWidth - 46, Math.max(6, orbDrag.rect.left + dx));
    const ny = Math.min(window.innerHeight - 46, Math.max(46, orbDrag.rect.top + dy));
    fabOrb.style.left = `${nx}px`;
    fabOrb.style.top = `${ny}px`;
    fabOrb.style.right = "auto";
    fabOrb.style.bottom = "auto";
  });
  fabOrb.addEventListener("pointerup", () => {
    if (!orbDrag) return;
    const moved = orbMoved;
    orbDrag = null;
    if (moved) {
      // 磁吸至最近左右边缘
      const rect = fabOrb.getBoundingClientRect();
      const snapLeft = rect.left + rect.width / 2 < window.innerWidth / 2;
      fabOrb.style.left = snapLeft ? "8px" : "auto";
      fabOrb.style.right = snapLeft ? "auto" : "8px";
    } else {
      fabMenu.classList.toggle("hidden");
    }
    bumpOrbActivity();
  });

  // 34px 扩展键条事件（阻止 mousedown 抢走软键盘焦点！）
  kbAccessoryBar.addEventListener("pointerdown", (e) => {
    if (keyboardOpen) e.preventDefault();
  });
  kbAccessoryBar.addEventListener("click", (e) => {
    const btn = e.target.closest("button");
    if (!btn) return;
    const sticky = btn.dataset.sticky;
    if (sticky) {
      if (sticky === "meta" && !stickyMods.meta) {
        // 单击 Win 先切换粘滞；若已点亮再点一次则直接发单击原生 Win 并关闭粘滞
        stickyMods.meta = true;
        syncStickyUi();
        showToast("已点亮粘滞 Win（再按字母发 Win+X，或再点一次发送单个 Win 键）");
        return;
      }
      if (sticky === "meta" && stickyMods.meta) {
        stickyMods.meta = false;
        syncStickyUi();
        sendComboOrKey("Win");
        return;
      }
      stickyMods[sticky] = !stickyMods[sticky];
      syncStickyUi();
      return;
    }
    if (btn.dataset.key) {
      sendComboOrKey(btn.dataset.key);
    }
  });

  // 顶栏、悬浮菜单与抽屉按钮绑定
  document.getElementById("btnTopConnect").addEventListener("click", () => toggleDrawer("connectDrawer"));
  document.getElementById("btnQuickOpenConnect").addEventListener("click", () => toggleDrawer("connectDrawer"));
  document.getElementById("btnP2pBadge").addEventListener("click", () => toggleDrawer("connectDrawer"));
  document.getElementById("btnTopMic").addEventListener("click", toggleMicrophone);
  document.getElementById("btnTopPortForward").addEventListener("click", () => toggleDrawer("portForwardDrawer"));
  document.getElementById("btnTopKeyboard").addEventListener("click", openSoftKeyboard);
  document.getElementById("btnHideKeyboard").addEventListener("click", closeSoftKeyboard);
  btnZoomCycle.addEventListener("click", cycleZoomLevel);

  document.getElementById("btnCloseFabMenu").addEventListener("click", () => fabMenu.classList.add("hidden"));
  document.getElementById("menuKeyboard").addEventListener("click", openSoftKeyboard);
  document.getElementById("menuShortcutStrip").addEventListener("click", () => {
    shortcutStripPinned = !shortcutStripPinned;
    syncAccessoryBarVisibility();
    fabMenu.classList.add("hidden");
    showToast(shortcutStripPinned ? "已开启底部 34px 超薄快捷条" : "已隐藏快捷条（零遮挡模式）");
  });
  document.getElementById("menuWinTap").addEventListener("click", () => {
    fabMenu.classList.add("hidden");
    sendComboOrKey("Win");
  });
  menuWinSticky.addEventListener("click", () => {
    stickyMods.meta = !stickyMods.meta;
    syncStickyUi();
    fabMenu.classList.add("hidden");
    showToast(stickyMods.meta ? "已锁定粘滞 Win（下一次按键自动组成 Win+键）" : "已解除粘滞 Win");
  });
  menuMic.addEventListener("click", () => {
    fabMenu.classList.add("hidden");
    toggleMicrophone();
  });
  document.getElementById("menuP2pRetry").addEventListener("click", () => {
    fabMenu.classList.add("hidden");
    if (activeRoom) startWebRtcSession(activeRoom, true);
    else showToast("请先接入远控会话后再重探 P2P");
  });
  document.getElementById("menuPortForward").addEventListener("click", () => toggleDrawer("portForwardDrawer"));
  menuTouchpad.addEventListener("click", () => {
    const show = touchpad.classList.toggle("hidden");
    menuTouchpad.classList.toggle("active", !show);
    fabMenu.classList.add("hidden");
  });
  menuWhiteboard.addEventListener("click", () => {
    whiteboardOn = !whiteboardOn;
    menuWhiteboard.classList.toggle("active", whiteboardOn);
    fabMenu.classList.add("hidden");
    showToast(whiteboardOn ? "已开启白板批注（拖拽画红线）" : "已关闭白板批注");
  });
  menuZoom.addEventListener("click", () => {
    cycleZoomLevel();
    fabMenu.classList.add("hidden");
  });
  menuImmersive.addEventListener("click", () => {
    immersiveMode = !immersiveMode;
    document.body.classList.toggle("immersive", immersiveMode);
    menuImmersive.classList.toggle("active", immersiveMode);
    fabMenu.classList.add("hidden");
    if (immersiveMode && document.documentElement.requestFullscreen) {
      document.documentElement.requestFullscreen().catch(() => {});
    } else if (!immersiveMode && document.fullscreenElement) {
      document.exitFullscreen().catch(() => {});
    }
    showToast(immersiveMode ? "已进入零遮挡沉浸全屏（点边缘悬浮球可操作）" : "已退出沉浸全屏");
  });
  document.getElementById("menuConnect").addEventListener("click", () => toggleDrawer("connectDrawer"));

  document.querySelectorAll("[data-close-drawer]").forEach((btn) => {
    btn.addEventListener("click", closeAllDrawers);
  });

  document.getElementById("btnRefreshRelays").addEventListener("click", refreshStatus);
  document.getElementById("btnRetryIce").addEventListener("click", () => {
    if (activeRoom) startWebRtcSession(activeRoom, true);
    else showToast("尚未接入远控会话");
  });
  document.getElementById("btnRedeemAssist").addEventListener("click", () => redeemAssist(assistInput.value));

  // 端口映射模板与增删启停
  document.getElementById("pfTemplates").addEventListener("click", (e) => {
    const chip = e.target.closest(".tpl-chip");
    if (!chip) return;
    document.getElementById("pfName").value = chip.dataset.name;
    document.getElementById("pfLocalPort").value = chip.dataset.local;
    document.getElementById("pfRemoteHost").value = "127.0.0.1";
    document.getElementById("pfRemotePort").value = chip.dataset.remote;
  });

  document.getElementById("btnAddPortForward").addEventListener("click", () => {
    const name = (document.getElementById("pfName").value || "隧道").trim();
    const localPort = Number(document.getElementById("pfLocalPort").value);
    const remoteHost = (document.getElementById("pfRemoteHost").value || "127.0.0.1").trim();
    const remotePort = Number(document.getElementById("pfRemotePort").value);
    if (!localPort || localPort < 1 || localPort > 65535 || !remotePort || remotePort < 1 || remotePort > 65535) {
      showToast("请输入 1~65535 范围内的有效本地与远端端口");
      return;
    }
    const rule = { id: `pf_${Date.now()}`, name, localPort, remoteHost, remotePort, enabled: true };
    pfRules.push(rule);
    savePortForwardRules();
    renderPortForwardList();
    sendCtrl({ type: "port_forward_upsert", rule });
    showToast(`已添加端口映射 ${name} (${localPort} → ${remotePort})`);
  });

  document.getElementById("pfList").addEventListener("click", (e) => {
    const toggleId = e.target.dataset?.pfToggle;
    const delId = e.target.dataset?.pfDel;
    if (toggleId) {
      const rule = pfRules.find((r) => r.id === toggleId);
      if (rule) {
        rule.enabled = !rule.enabled;
        savePortForwardRules();
        renderPortForwardList();
        sendCtrl({ type: "port_forward_toggle", id: rule.id, enabled: rule.enabled });
      }
    } else if (delId) {
      pfRules = pfRules.filter((r) => r.id !== delId);
      savePortForwardRules();
      renderPortForwardList();
      sendCtrl({ type: "port_forward_remove", id: delId });
    }
  });

  // 虚拟触控板交互
  surface.addEventListener("pointerdown", (e) => {
    lastTouch = { x: e.clientX, y: e.clientY };
    surface.setPointerCapture(e.pointerId);
  });
  surface.addEventListener("pointermove", (e) => {
    if (!lastTouch) return;
    const dx = (e.clientX - lastTouch.x) / 360;
    const dy = (e.clientY - lastTouch.y) / 220;
    lastTouch = { x: e.clientX, y: e.clientY };
    cursor.x = Math.min(1, Math.max(0, cursor.x + dx));
    cursor.y = Math.min(1, Math.max(0, cursor.y + dy));
    virtualCursor.classList.remove("hidden");
    updateCursorIndicator();
    sendCtrl({ type: "mouse_move", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
  });
  surface.addEventListener("pointerup", () => { lastTouch = null; });
  document.getElementById("tpLeft").addEventListener("click", () => {
    sendCtrl({ type: "mouse_click", button: "left", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
  });
  document.getElementById("tpMiddle").addEventListener("click", () => {
    sendCtrl({ type: "mouse_click", button: "middle", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
  });
  document.getElementById("tpRight").addEventListener("click", () => {
    sendCtrl({ type: "mouse_click", button: "right", x_norm: Math.round(cursor.x * 65535), y_norm: Math.round(cursor.y * 65535) });
  });
  document.getElementById("tpClose").addEventListener("click", () => {
    touchpad.classList.add("hidden");
    menuTouchpad.classList.remove("active");
  });

  // === FullDesk 灵感工坊移动端增强：游戏虚拟摇杆、自定义按键、方向锁定、剪贴板同步与触控波纹 ===
  const rippleLayer = document.getElementById("rippleLayer");
  const gamepadLayer = document.getElementById("gamepadLayer");
  const gpStickZone = document.getElementById("gpStickZone");
  const gpStickKnob = document.getElementById("gpStickKnob");
  const gpButtonsLayer = document.getElementById("gpButtonsLayer");
  const menuGamepad = document.getElementById("menuGamepad");
  const menuOrientLock = document.getElementById("menuOrientLock");
  const menuClipboard = document.getElementById("menuClipboard");
  const menuRippleFx = document.getElementById("menuRippleFx");
  const btnGpEditMode = document.getElementById("btnGpEditMode");

  const GP_STORAGE_KEY = "fulldesk_mobile_gamepad_v1";
  const DEFAULT_GP_BUTTONS = [
    { id: "space", label: "Space", key: " ", xPct: 86, yPct: 78 },
    { id: "shift", label: "Shift", key: "Shift", xPct: 74, yPct: 82 },
    { id: "e", label: "E", key: "e", xPct: 86, yPct: 60 },
    { id: "f", label: "F", key: "f", xPct: 74, yPct: 64 },
    { id: "r", label: "R", key: "r", xPct: 86, yPct: 43 },
    { id: "esc", label: "Esc", key: "Escape", xPct: 16, yPct: 22 },
  ];

  let rippleFxEnabled = true;
  let gamepadOpen = false;
  let gamepadEditMode = false;
  let orientMode = "auto"; // auto -> portrait -> landscape
  let gpButtons = loadGamepadButtons();

  function loadGamepadButtons() {
    try {
      const raw = localStorage.getItem(GP_STORAGE_KEY);
      const parsed = raw ? JSON.parse(raw) : null;
      if (Array.isArray(parsed) && parsed.length > 0) return parsed;
    } catch (_) {}
    return DEFAULT_GP_BUTTONS.map((b) => ({ ...b }));
  }

  function saveGamepadButtons() {
    try {
      localStorage.setItem(GP_STORAGE_KEY, JSON.stringify(gpButtons));
    } catch (_) {}
  }

  function spawnTouchRipple(clientX, clientY) {
    if (!rippleFxEnabled || !rippleLayer || !remoteStage) return;
    const rect = remoteStage.getBoundingClientRect();
    const el = document.createElement("span");
    el.className = "touch-ripple";
    el.style.left = `${clientX - rect.left}px`;
    el.style.top = `${clientY - rect.top}px`;
    rippleLayer.appendChild(el);
    setTimeout(() => el.remove(), 440);
  }

  remoteStage.addEventListener("pointerdown", (e) => {
    if (rippleFxEnabled && !gamepadEditMode) {
      spawnTouchRipple(e.clientX, e.clientY);
    }
  });

  if (menuRippleFx) {
    menuRippleFx.classList.add("active");
    menuRippleFx.addEventListener("click", () => {
      rippleFxEnabled = !rippleFxEnabled;
      menuRippleFx.classList.toggle("active", rippleFxEnabled);
      showToast(rippleFxEnabled ? "已开启触控光波涟漪特效" : "已关闭触控光波涟漪");
      fabMenu.classList.add("hidden");
    });
  }

  // 方向锁定：自动 -> 锁定竖屏 -> 锁定横屏
  if (menuOrientLock) {
    menuOrientLock.addEventListener("click", async () => {
      orientMode = orientMode === "auto" ? "portrait" : orientMode === "portrait" ? "landscape" : "auto";
      const labelMap = { auto: "📱 方向自动", portrait: "📱 锁定竖屏", landscape: "📱 锁定横屏" };
      menuOrientLock.textContent = labelMap[orientMode];
      menuOrientLock.classList.toggle("active", orientMode !== "auto");
      try {
        if (orientMode === "auto") {
          if (screen.orientation && screen.orientation.unlock) screen.orientation.unlock();
          showToast("已恢复屏幕方向自动旋转");
        } else if (screen.orientation && screen.orientation.lock) {
          await screen.orientation.lock(orientMode);
          showToast(orientMode === "portrait" ? "已锁定竖屏操控" : "已锁定横屏操控");
        } else {
          showToast("当前浏览器不支持原生方向锁定，请通过系统控制中心锁定");
        }
      } catch (_) {
        showToast("已切换方向偏好（部分浏览器需进入沉浸全屏后生效）");
      }
      fabMenu.classList.add("hidden");
    });
  }

  // 手机 -> 电脑一键发送剪贴板文本（会话级安全触发）
  if (menuClipboard) {
    menuClipboard.addEventListener("click", async () => {
      fabMenu.classList.add("hidden");
      try {
        const text = navigator.clipboard && navigator.clipboard.readText
          ? await navigator.clipboard.readText()
          : "";
        if (text) {
          sendCtrl({ type: "clipboard_text", text });
          showToast(`已同步手机剪贴板至远端（${text.length} 字符）`);
          return;
        }
      } catch (_) {}
      const manual = window.prompt("粘贴要发送到远端电脑剪贴板的文本：");
      if (manual && manual.length > 0) {
        sendCtrl({ type: "clipboard_text", text: manual });
        showToast(`已发送剪贴板文本至远端（${manual.length} 字符）`);
      }
    });
  }

  // WASD 8 向多点触控虚拟摇杆
  const activeStickKeys = new Set();
  let stickPointerId = null;

  function setStickKey(k, pressed) {
    if (pressed && !activeStickKeys.has(k)) {
      activeStickKeys.add(k);
      sendCtrl({ type: "key_event", key: k, state: "down" });
    } else if (!pressed && activeStickKeys.has(k)) {
      activeStickKeys.delete(k);
      sendCtrl({ type: "key_event", key: k, state: "up" });
    }
  }

  function releaseAllStickKeys() {
    for (const k of Array.from(activeStickKeys)) {
      sendCtrl({ type: "key_event", key: k, state: "up" });
    }
    activeStickKeys.clear();
    if (gpStickKnob) gpStickKnob.style.transform = "translate(0px, 0px)";
  }

  function updateStickFromPoint(clientX, clientY) {
    if (!gpStickZone || !gpStickKnob) return;
    const rect = gpStickZone.getBoundingClientRect();
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    const maxR = rect.width * 0.36;
    let dx = clientX - cx;
    let dy = clientY - cy;
    const dist = Math.hypot(dx, dy);
    if (dist > maxR && dist > 0) {
      dx = (dx / dist) * maxR;
      dy = (dy / dist) * maxR;
    }
    gpStickKnob.style.transform = `translate(${dx.toFixed(1)}px, ${dy.toFixed(1)}px)`;
    const dead = maxR * 0.28;
    setStickKey("w", dy < -dead);
    setStickKey("s", dy > dead);
    setStickKey("a", dx < -dead);
    setStickKey("d", dx > dead);
  }

  if (gpStickZone) {
    gpStickZone.addEventListener("pointerdown", (e) => {
      if (gamepadEditMode) return;
      e.stopPropagation();
      stickPointerId = e.pointerId;
      gpStickZone.setPointerCapture(e.pointerId);
      updateStickFromPoint(e.clientX, e.clientY);
    });
    gpStickZone.addEventListener("pointermove", (e) => {
      if (e.pointerId !== stickPointerId) return;
      e.stopPropagation();
      updateStickFromPoint(e.clientX, e.clientY);
    });
    const endStick = (e) => {
      if (e.pointerId !== stickPointerId) return;
      stickPointerId = null;
      releaseAllStickKeys();
    };
    gpStickZone.addEventListener("pointerup", endStick);
    gpStickZone.addEventListener("pointercancel", endStick);
  }

  function renderGamepadButtons() {
    if (!gpButtonsLayer) return;
    gpButtonsLayer.innerHTML = "";
    gpButtons.forEach((btn, index) => {
      const el = document.createElement("button");
      el.type = "button";
      el.className = "gp-key-btn" + (gamepadEditMode ? " editing" : "");
      el.style.left = `calc(${btn.xPct}% - 26px)`;
      el.style.top = `calc(${btn.yPct}% - 26px)`;
      el.textContent = btn.label;

      if (gamepadEditMode) {
        const del = document.createElement("span");
        del.className = "gp-key-del";
        del.textContent = "×";
        del.addEventListener("pointerdown", (ev) => {
          ev.stopPropagation();
          gpButtons.splice(index, 1);
          saveGamepadButtons();
          renderGamepadButtons();
        });
        el.appendChild(del);

        let dragPid = null;
        el.addEventListener("pointerdown", (ev) => {
          ev.stopPropagation();
          dragPid = ev.pointerId;
          el.setPointerCapture(ev.pointerId);
        });
        el.addEventListener("pointermove", (ev) => {
          if (ev.pointerId !== dragPid) return;
          const rect = remoteStage.getBoundingClientRect();
          btn.xPct = Math.round(Math.min(94, Math.max(6, ((ev.clientX - rect.left) / rect.width) * 100)));
          btn.yPct = Math.round(Math.min(92, Math.max(12, ((ev.clientY - rect.top) / rect.height) * 100)));
          el.style.left = `calc(${btn.xPct}% - 26px)`;
          el.style.top = `calc(${btn.yPct}% - 26px)`;
        });
        el.addEventListener("pointerup", (ev) => {
          if (ev.pointerId !== dragPid) return;
          dragPid = null;
          saveGamepadButtons();
        });
      } else {
        el.addEventListener("pointerdown", (ev) => {
          ev.stopPropagation();
          el.classList.add("pressed");
          sendCtrl({ type: "key_event", key: btn.key, state: "down" });
        });
        const rel = (ev) => {
          ev.stopPropagation();
          if (el.classList.contains("pressed")) {
            el.classList.remove("pressed");
            sendCtrl({ type: "key_event", key: btn.key, state: "up" });
          }
        };
        el.addEventListener("pointerup", rel);
        el.addEventListener("pointercancel", rel);
        el.addEventListener("pointerleave", rel);
      }
      gpButtonsLayer.appendChild(el);
    });
  }

  function setGamepadOpen(open) {
    gamepadOpen = open;
    if (!open) {
      gamepadEditMode = false;
      releaseAllStickKeys();
    }
    if (gamepadLayer) gamepadLayer.classList.toggle("hidden", !open);
    if (menuGamepad) menuGamepad.classList.toggle("active", open);
    if (btnGpEditMode) btnGpEditMode.textContent = gamepadEditMode ? "完成编辑" : "编辑布局";
    renderGamepadButtons();
  }

  if (menuGamepad) {
    menuGamepad.addEventListener("click", () => {
      setGamepadOpen(!gamepadOpen);
      showToast(gamepadOpen ? "已开启游戏虚拟操控（支持 WASD 摇杆与自定义按键）" : "已关闭游戏虚拟操控");
      fabMenu.classList.add("hidden");
    });
  }
  const btnGpClose = document.getElementById("btnGpClose");
  if (btnGpClose) btnGpClose.addEventListener("click", () => setGamepadOpen(false));
  if (btnGpEditMode) {
    btnGpEditMode.addEventListener("click", () => {
      gamepadEditMode = !gamepadEditMode;
      btnGpEditMode.textContent = gamepadEditMode ? "完成编辑" : "编辑布局";
      renderGamepadButtons();
      showToast(gamepadEditMode ? "编辑模式：拖动按键调整位置，点 × 删除" : "布局已自动保存");
    });
  }
  const btnGpAddKey = document.getElementById("btnGpAddKey");
  if (btnGpAddKey) {
    btnGpAddKey.addEventListener("click", () => {
      const key = window.prompt("输入要添加的按键名（如 Q、Tab、1、Ctrl、Enter）：", "Q");
      if (!key || !key.trim()) return;
      const clean = key.trim();
      gpButtons.push({
        id: `custom_${Date.now()}`,
        label: clean.slice(0, 6),
        key: clean.length === 1 ? clean.toLowerCase() : clean,
        xPct: 56,
        yPct: 50,
      });
      saveGamepadButtons();
      renderGamepadButtons();
      showToast(`已添加虚拟按键「${clean}」`);
    });
  }
  const btnGpReset = document.getElementById("btnGpReset");
  if (btnGpReset) {
    btnGpReset.addEventListener("click", () => {
      gpButtons = DEFAULT_GP_BUTTONS.map((b) => ({ ...b }));
      saveGamepadButtons();
      renderGamepadButtons();
      showToast("已恢复默认游戏按键布局");
    });
  }

  // 初始化
  syncVisualViewport();
  renderPortForwardList();
  syncMicUi();
  syncStickyUi();
  bumpOrbActivity();

  const params = new URLSearchParams(window.location.search);
  if (params.get("assist")) {
    assistInput.value = params.get("assist");
    redeemAssist(params.get("assist"));
  }
  refreshStatus();
})();
